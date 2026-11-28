// The Device tab: an iOS Simulator in the side pane, through serve-sim. First what it needs
// (`device.setup`: Apple silicon, Xcode, an iOS runtime, Node, serve-sim); serve-sim is
// installed only when the person clicks Install, with the exact command shown first. Then a
// simulator picker grouped by runtime (`device.list`), Refresh, Boot, and Shut down (asked
// first). A booted simulator streams into a <canvas>: the bridge proxies serve-sim's MJPEG
// (its port and token never reach this page) and each JPEG is drawn with createImageBitmap,
// then acked. The stream closes while the tab or the window is hidden (that is the pause;
// the daemon keeps serve-sim for its grace period). Pointer → touch in 0..1, keys and text
// while the canvas is focused, Home / Lock / Volume buttons and Rotate. Every input is
// checked again by the bridge's closed enum.
import { type KeyboardEvent, type PointerEvent, useCallback, useEffect, useRef, useState } from "react";
import { useEnv } from "../env";
import { deviceFrameAck, deviceInput, deviceStreamClose, deviceStreamOpen } from "../lib/daemon";
import { useT } from "../lib/i18n";
import { type DeviceInput, type DeviceOrientation, type DeviceSetup, type DeviceView, M } from "../lib/protocol";

const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

/** Keys sent as keys (the rest of what is typed goes as text). */
export const KEYS = new Set([
  "Enter",
  "NumpadEnter",
  "Escape",
  "Backspace",
  "Tab",
  "Delete",
  "Home",
  "End",
  "PageUp",
  "PageDown",
  "ArrowUp",
  "ArrowDown",
  "ArrowLeft",
  "ArrowRight",
]);

/** Rotate's order: a quarter turn each click. */
export const ROTATION: DeviceOrientation[] = ["portrait", "landscape_right", "portrait_upside_down", "landscape_left"];

const clamp01 = (v: number) => (Number.isFinite(v) ? Math.min(1, Math.max(0, v)) : 0);

/** A pointer at (`x`, `y`) on a box, as 0..1 of its width and height. */
export function normalize(x: number, y: number, box: { left: number; top: number; width: number; height: number }): { x: number; y: number } {
  if (box.width <= 0 || box.height <= 0) return { x: 0, y: 0 };
  return { x: clamp01((x - box.left) / box.width), y: clamp01((y - box.top) / box.height) };
}

/** Whether the page is shown (a hidden window pauses the stream). */
function useVisible(): boolean {
  const [visible, setVisible] = useState(() => typeof document === "undefined" || document.visibilityState !== "hidden");
  useEffect(() => {
    const on = () => setVisible(document.visibilityState !== "hidden");
    document.addEventListener("visibilitychange", on);
    return () => document.removeEventListener("visibilitychange", on);
  }, []);
  return visible;
}

type Setup = { k: "loading" } | { k: "failed"; error: string } | { k: "ok"; setup: DeviceSetup };

export function DeviceTab({ taskId, udid, onPick }: { taskId: string; udid: string; onPick(udid: string): void }) {
  const t = useT();
  const { rpc } = useEnv();
  const [setup, setSetup] = useState<Setup>({ k: "loading" });
  const [installing, setInstalling] = useState(false);
  const [installError, setInstallError] = useState<string | null>(null);
  const alive = useRef(true);
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);
  const check = useCallback(() => {
    setSetup({ k: "loading" });
    rpc<DeviceSetup>(M.deviceSetup).then(
      (s) => alive.current && setSetup(s && typeof s === "object" ? { k: "ok", setup: s } : { k: "failed", error: "the daemon sent no setup" }),
      (e: unknown) => alive.current && setSetup({ k: "failed", error: message(e) }),
    );
  }, [rpc]);
  useEffect(check, [check]);
  const install = () => {
    setInstalling(true);
    setInstallError(null);
    rpc<DeviceSetup>(M.deviceToolInstall).then(
      (s) => {
        if (!alive.current) return;
        setInstalling(false);
        if (s && typeof s === "object") setSetup({ k: "ok", setup: s });
      },
      (e: unknown) => {
        if (!alive.current) return;
        setInstalling(false);
        setInstallError(message(e));
      },
    );
  };

  if (setup.k === "loading") return <p className="muted small">{t("device.loading")}</p>;
  if (setup.k === "failed")
    return (
      <div className="device-tab">
        <p role="alert" className="small device-bad">
          {t("device.failed", { error: setup.error })}
        </p>
        <button type="button" className="btn btn-small" onClick={check}>
          {t("device.retry")}
        </button>
      </div>
    );
  const s = setup.setup;
  if (!s.ready) {
    const rows: [string, boolean, string?][] = [
      [t("device.check.arm64"), s.arm64],
      [t("device.check.xcode"), s.xcode],
      [t("device.check.runtime"), s.ios_runtime],
      [t("device.check.node"), s.node.found, s.node.version],
      [t("device.check.serveSim", { version: s.serve_sim.pinned }), s.serve_sim.installed, s.serve_sim.version],
    ];
    // serve-sim is the one thing Mirante can install; the rest is the person's (Xcode, Node).
    const canInstall = !s.serve_sim.installed && s.arm64 && s.node.found;
    return (
      <div className="device-tab">
        <h3 className="device-head">{t("device.setup")}</h3>
        <ul className="device-checks">
          {rows.map(([label, ok, version]) => (
            <li key={label} className={ok ? "device-ok" : "device-missing"}>
              <span aria-hidden="true">{ok ? "✓" : "✗"}</span> {label}
              <span className="muted"> — {ok ? (version ? `${t("device.found")} (${version})` : t("device.found")) : t("device.missing")}</span>
            </li>
          ))}
        </ul>
        {s.serve_sim.other && <p className="muted small">{t("device.otherVersion", { version: s.serve_sim.other })}</p>}
        {canInstall && (
          <div className="device-install">
            <p className="small">{t("device.installWhat")}</p>
            <code className="device-command">{s.install_command}</code>
            <button type="button" className="btn btn-small" disabled={installing} onClick={install}>
              {installing ? t("device.installing") : t("device.install")}
            </button>
          </div>
        )}
        {installError && (
          <p role="alert" className="small device-bad">
            {t("device.installFailed", { error: installError })}
          </p>
        )}
        <button type="button" className="btn btn-small btn-ghost" onClick={check}>
          {t("device.refresh")}
        </button>
      </div>
    );
  }
  return <Devices taskId={taskId} udid={udid} onPick={onPick} />;
}

function Devices({ taskId, udid, onPick }: { taskId: string; udid: string; onPick(udid: string): void }) {
  const t = useT();
  const { rpc } = useEnv();
  const [list, setList] = useState<DeviceView[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [asking, setAsking] = useState(false);
  const alive = useRef(true);
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);
  const refresh = useCallback(() => {
    rpc<DeviceView[]>(M.deviceList).then(
      (l) => {
        if (!alive.current) return;
        setList(Array.isArray(l) ? l : []);
        setError(null);
      },
      (e: unknown) => alive.current && setError(message(e)),
    );
  }, [rpc]);
  useEffect(refresh, [refresh]);
  const device = list?.find((d) => d.udid === udid) ?? null;
  const act = (method: string) => {
    if (!device) return;
    setBusy(true);
    setError(null);
    rpc(method, { udid: device.udid })
      .catch((e: unknown) => alive.current && setError(message(e)))
      .finally(() => {
        if (!alive.current) return;
        setBusy(false);
        refresh();
      });
  };
  const runtimes = [...new Set((list ?? []).map((d) => d.runtime))];
  const booted = device?.state === "Booted";
  return (
    <div className="device-tab">
      <div className="device-bar">
        <select
          className="editor-select device-picker"
          aria-label={t("device.pick")}
          value={device ? device.udid : ""}
          onChange={(e) => {
            setAsking(false);
            onPick(e.target.value);
          }}
        >
          <option value="">{t("device.pickNone")}</option>
          {runtimes.map((r) => (
            <optgroup key={r} label={r}>
              {(list ?? [])
                .filter((d) => d.runtime === r)
                .map((d) => (
                  <option key={d.udid} value={d.udid}>
                    {d.name} ({d.state})
                  </option>
                ))}
            </optgroup>
          ))}
        </select>
        <button type="button" className="btn btn-small btn-ghost" onClick={refresh}>
          {t("device.refresh")}
        </button>
        {device && !booted && (
          <button type="button" className="btn btn-small" disabled={busy || device.state === "Booting"} onClick={() => act(M.deviceBoot)}>
            {busy || device.state === "Booting" ? t("device.booting") : t("device.boot")}
          </button>
        )}
        {device && booted && (
          <button type="button" className="btn btn-small btn-ghost" disabled={busy} onClick={() => setAsking(true)}>
            {t("device.shutdown")}
          </button>
        )}
      </div>
      {asking && device && (
        <div role="alertdialog" aria-label={t("device.shutdownAsk", { name: device.name })} className="device-confirm">
          <p className="small">{t("device.shutdownAsk", { name: device.name })}</p>
          <button
            type="button"
            className="btn btn-small btn-danger"
            onClick={() => {
              setAsking(false);
              act(M.deviceShutdown);
            }}
          >
            {t("device.shutdownYes")}
          </button>
          <button type="button" className="btn btn-small btn-ghost" autoFocus onClick={() => setAsking(false)}>
            {t("device.cancel")}
          </button>
        </div>
      )}
      {error && (
        <p role="alert" className="small device-bad">
          {error}
        </p>
      )}
      <p className="muted small">{t("device.cost")}</p>
      {list && list.length === 0 && <p className="muted small">{t("device.none")}</p>}
      {device && !booted && <p className="muted small">{t("device.notBooted", { name: device.name })}</p>}
      {device && booted && <Screen key={device.udid} taskId={taskId} device={device} />}
    </div>
  );
}

type Stream = { k: "connecting" } | { k: "on" } | { k: "paused" } | { k: "ended"; why: string };

/** A booted simulator, live. */
function Screen({ taskId, device }: { taskId: string; device: DeviceView }) {
  const t = useT();
  const visible = useVisible();
  const canvas = useRef<HTMLCanvasElement>(null);
  const id = useRef<number | null>(null);
  const [stream, setStream] = useState<Stream>({ k: "connecting" });
  const [attempt, setAttempt] = useState(0);
  const [inputError, setInputError] = useState<string | null>(null);
  const [turn, setTurn] = useState(0);
  const down = useRef(false);

  useEffect(() => {
    if (!visible) {
      setStream({ k: "paused" });
      return;
    }
    let live = true;
    // Frames drawn before the open resolved (no id yet): acked once it does.
    let early = 0;
    const ack = () => {
      if (id.current !== null) void deviceFrameAck(id.current);
      else early++;
    };
    const draw = (jpeg: Uint8Array) => {
      if (!live) return;
      createImageBitmap(new Blob([jpeg as BlobPart], { type: "image/jpeg" })).then(
        (bmp) => {
          const c = canvas.current;
          if (live && c) {
            if (c.width !== bmp.width || c.height !== bmp.height) {
              c.width = bmp.width;
              c.height = bmp.height;
            }
            c.getContext("2d")?.drawImage(bmp, 0, 0);
          }
          bmp.close?.();
          if (live) setStream((s) => (s.k === "on" ? s : { k: "on" }));
          ack();
        },
        () => ack(),
      );
    };
    setStream({ k: "connecting" });
    deviceStreamOpen(device.udid, taskId, draw, (why) => {
      if (!live) return;
      id.current = null;
      setStream({ k: "ended", why });
    }).then(
      (n) => {
        if (!live) {
          void deviceStreamClose(n);
          return;
        }
        id.current = n;
        for (; early > 0; early--) void deviceFrameAck(n);
      },
      (e: unknown) => live && setStream({ k: "ended", why: message(e) }),
    );
    return () => {
      live = false;
      if (id.current !== null) void deviceStreamClose(id.current);
      id.current = null;
    };
  }, [device.udid, taskId, visible, attempt]);

  const send = (ev: DeviceInput) => {
    if (id.current === null) return;
    deviceInput(id.current, ev).then(
      () => setInputError(null),
      (e: unknown) => setInputError(message(e)),
    );
  };
  const touch = (phase: "begin" | "move" | "end", e: PointerEvent<HTMLCanvasElement>) => {
    const { x, y } = normalize(e.clientX, e.clientY, e.currentTarget.getBoundingClientRect());
    send({ type: "touch", phase, x, y });
  };
  const onKeyDown = (e: KeyboardEvent<HTMLCanvasElement>) => {
    if (e.metaKey || e.ctrlKey) return;
    if (KEYS.has(e.code)) {
      e.preventDefault();
      send({ type: "key", code: e.code, down: true });
    } else if (e.key.length === 1) {
      e.preventDefault();
      send({ type: "text", text: e.key });
    }
  };
  const onKeyUp = (e: KeyboardEvent<HTMLCanvasElement>) => {
    if (KEYS.has(e.code)) {
      e.preventDefault();
      send({ type: "key", code: e.code, down: false });
    }
  };
  const on = stream.k === "on";
  return (
    <div className="device-screen-wrap">
      <div className="device-bar">
        <button type="button" className="btn btn-small btn-ghost" disabled={!on} onClick={() => send({ type: "button", button: "home" })}>
          {t("device.home")}
        </button>
        <button type="button" className="btn btn-small btn-ghost" disabled={!on} onClick={() => send({ type: "button", button: "lock" })}>
          {t("device.lock")}
        </button>
        <button type="button" className="btn btn-small btn-ghost" aria-label={t("device.volDown")} title={t("device.volDown")} disabled={!on} onClick={() => send({ type: "button", button: "volume_down" })}>
          −
        </button>
        <button type="button" className="btn btn-small btn-ghost" aria-label={t("device.volUp")} title={t("device.volUp")} disabled={!on} onClick={() => send({ type: "button", button: "volume_up" })}>
          +
        </button>
        <button
          type="button"
          className="btn btn-small btn-ghost"
          disabled={!on}
          onClick={() => {
            const next = (turn + 1) % ROTATION.length;
            setTurn(next);
            send({ type: "rotate", orientation: ROTATION[next] });
          }}
        >
          {t("device.rotate")}
        </button>
      </div>
      {stream.k === "connecting" && <p className="muted small">{t("device.connecting", { name: device.name })}</p>}
      {stream.k === "paused" && <p className="muted small">{t("device.paused")}</p>}
      {stream.k === "ended" && (
        <div className="device-ended">
          <p role="alert" className="small device-bad">
            {t("device.ended", { why: stream.why })}
          </p>
          <button type="button" className="btn btn-small" onClick={() => setAttempt((n) => n + 1)}>
            {t("device.reconnect")}
          </button>
        </div>
      )}
      {inputError && <p className="small device-bad">{t("device.inputFailed", { error: inputError })}</p>}
      <canvas
        ref={canvas}
        className="device-screen"
        tabIndex={0}
        role="img"
        aria-label={t("device.screen", { name: device.name })}
        hidden={stream.k !== "on"}
        onPointerDown={(e) => {
          down.current = true;
          e.currentTarget.focus();
          e.currentTarget.setPointerCapture?.(e.pointerId);
          touch("begin", e);
        }}
        onPointerMove={(e) => {
          if (down.current) touch("move", e);
        }}
        onPointerUp={(e) => {
          if (!down.current) return;
          down.current = false;
          touch("end", e);
        }}
        onPointerCancel={(e) => {
          if (!down.current) return;
          down.current = false;
          touch("end", e);
        }}
        onKeyDown={onKeyDown}
        onKeyUp={onKeyUp}
        onPaste={(e) => {
          const text = e.clipboardData.getData("text").slice(0, 1024);
          if (!text) return;
          e.preventDefault();
          send({ type: "text", text });
        }}
      />
    </div>
  );
}
