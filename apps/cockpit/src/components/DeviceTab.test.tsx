import { act, fireEvent, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const dev = vi.hoisted(() => ({
  open: vi.fn(),
  ack: vi.fn(async () => {}),
  input: vi.fn(async () => {}),
  close: vi.fn(async () => {}),
}));
vi.mock("../lib/daemon", async (actual) => ({
  ...(await actual<typeof import("../lib/daemon")>()),
  deviceStreamOpen: dev.open,
  deviceFrameAck: dev.ack,
  deviceInput: dev.input,
  deviceStreamClose: dev.close,
}));

import { M, type DeviceSetup, type DeviceView } from "../lib/protocol";
import { makeEnv, renderWith } from "../test/env";
import { DeviceTab, normalize, ROTATION } from "./DeviceTab";

const UDID = "5B8E9D9C-0F0A-4A6B-9D0E-1C2B3A4D5E6F";
const OTHER = "11111111-2222-3333-4444-555555555555";
const ready: DeviceSetup = {
  arm64: true,
  xcode: true,
  ios_runtime: true,
  node: { found: true, version: "22.1.0" },
  serve_sim: { installed: true, version: "0.1.49", pinned: "0.1.49" },
  install_command: "npm ci --prefix ~/.mirante/tools --ignore-scripts --no-audit --no-fund --no-update-notifier --registry=https://registry.npmjs.org/",
  ready: true,
};
const missing: DeviceSetup = { ...ready, serve_sim: { installed: false, pinned: "0.1.49" }, ready: false };
const list: DeviceView[] = [
  { udid: UDID, name: "iPhone 16", runtime: "iOS 18.2", state: "Booted", streaming: false },
  { udid: OTHER, name: "iPad Air", runtime: "iOS 17.5", state: "Shutdown", streaming: false },
];

type OnFrame = (b: Uint8Array) => void;
type OnEnd = (why: string) => void;
let frames: OnFrame | null = null;
let ended: OnEnd | null = null;
const drawn: unknown[] = [];

beforeEach(() => {
  frames = ended = null;
  drawn.length = 0;
  dev.open.mockReset();
  dev.open.mockImplementation(async (_u: string, _t: string, f: OnFrame, e: OnEnd) => {
    frames = f;
    ended = e;
    return 9;
  });
  dev.ack.mockClear();
  dev.input.mockClear();
  dev.close.mockClear();
  vi.stubGlobal(
    "createImageBitmap",
    vi.fn(async (b: Blob) => ({ width: 390, height: 844, blob: b, close: vi.fn() })),
  );
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockImplementation((() => ({ drawImage: (bmp: unknown) => drawn.push(bmp) })) as never);
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

function mount(udid: string, answers: Record<string, unknown> = {}) {
  const h = makeEnv({ [M.deviceSetup]: ready, [M.deviceList]: list, [M.deviceBoot]: {}, [M.deviceShutdown]: {}, ...answers });
  const onPick = vi.fn();
  const r = renderWith(h.env, <DeviceTab taskId="t1" udid={udid} onPick={onPick} />);
  return { ...h, ...r, onPick };
}

async function streaming() {
  const h = mount(UDID);
  await waitFor(() => expect(dev.open).toHaveBeenCalled());
  await act(async () => {
    frames!(new Uint8Array([0xff, 0xd8, 0xff, 0xd9]));
  });
  const canvas = await screen.findByRole("img", { name: /Screen of iPhone 16/ });
  await waitFor(() => expect(canvas).not.toHaveAttribute("hidden"));
  return { ...h, canvas };
}

describe("DeviceTab", () => {
  it("setup: lists what is missing and shows the exact install command; installs only on click", async () => {
    const { calls } = mount("", { [M.deviceSetup]: missing, [M.deviceToolInstall]: ready });
    expect(await screen.findByText("What the iOS Simulator needs")).toBeInTheDocument();
    expect(screen.getByText(/serve-sim 0\.1\.49/).closest("li")).toHaveTextContent("missing");
    expect(screen.getByText(missing.install_command)).toBeInTheDocument();
    expect(calls.map((c) => c[0])).not.toContain(M.deviceToolInstall);
    await userEvent.click(screen.getByRole("button", { name: "Install serve-sim" }));
    await waitFor(() => expect(calls.map((c) => c[0])).toContain(M.deviceToolInstall));
    // Ready now: the picker shows.
    expect(await screen.findByRole("combobox", { name: "Simulator" })).toBeInTheDocument();
  });

  it("setup: no Install button when Node is missing (Mirante installs serve-sim only)", async () => {
    mount("", { [M.deviceSetup]: { ...missing, node: { found: false } } });
    expect(await screen.findByText(/Node 20 or later/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Install serve-sim" })).toBeNull();
  });

  it("the picker groups simulators by runtime and picking one retargets the tab", async () => {
    const { onPick, container } = mount("");
    const pick = await screen.findByRole("combobox", { name: "Simulator" });
    await waitFor(() => expect(container.querySelectorAll("optgroup")).toHaveLength(2));
    expect([...container.querySelectorAll("optgroup")].map((g) => g.getAttribute("label"))).toEqual(["iOS 18.2", "iOS 17.5"]);
    await userEvent.selectOptions(pick, OTHER);
    expect(onPick).toHaveBeenCalledWith(OTHER);
    expect(dev.open).not.toHaveBeenCalled();
  });

  it("a shut-down simulator offers Boot (device.boot for its udid) and no stream", async () => {
    const { calls } = mount(OTHER);
    await userEvent.click(await screen.findByRole("button", { name: "Boot" }));
    await waitFor(() => expect(calls).toContainEqual([M.deviceBoot, { udid: OTHER }]));
    expect(dev.open).not.toHaveBeenCalled();
  });

  it("Shut down asks first; Cancel sends nothing, confirming sends device.shutdown", async () => {
    const { calls } = await streaming();
    await userEvent.click(screen.getByRole("button", { name: "Shut down" }));
    const ask = screen.getByRole("alertdialog");
    expect(ask).toHaveTextContent("Shut down iPhone 16?");
    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(calls.map((c) => c[0])).not.toContain(M.deviceShutdown);
    await userEvent.click(screen.getByRole("button", { name: "Shut down" }));
    const yes = screen.getAllByRole("button", { name: "Shut down" }).find((b) => b.closest("[role=alertdialog]"))!;
    await userEvent.click(yes);
    await waitFor(() => expect(calls).toContainEqual([M.deviceShutdown, { udid: UDID }]));
  });

  it("a booted simulator streams: frames are decoded from a JPEG blob, drawn, and acked", async () => {
    await streaming();
    expect(dev.open).toHaveBeenCalledWith(UDID, "t1", expect.any(Function), expect.any(Function));
    const blob = (vi.mocked(createImageBitmap).mock.calls[0][0] as Blob);
    expect(blob.type).toBe("image/jpeg");
    expect(drawn).toHaveLength(1);
    await waitFor(() => expect(dev.ack).toHaveBeenCalledWith(9));
  });

  it("pointer → touch in 0..1 (begin, move, end); outside the box is clamped", async () => {
    const { canvas } = await streaming();
    vi.spyOn(canvas, "getBoundingClientRect").mockReturnValue({ left: 10, top: 20, width: 200, height: 400 } as DOMRect);
    fireEvent.pointerDown(canvas, { clientX: 110, clientY: 120, pointerId: 1 });
    fireEvent.pointerMove(canvas, { clientX: 210, clientY: 420, pointerId: 1 });
    fireEvent.pointerUp(canvas, { clientX: 500, clientY: -5, pointerId: 1 });
    // A move with no button down is not a touch.
    fireEvent.pointerMove(canvas, { clientX: 50, clientY: 50, pointerId: 1 });
    expect(dev.input.mock.calls.map((c) => (c as unknown[])[1])).toEqual([
      { type: "touch", phase: "begin", x: 0.5, y: 0.25 },
      { type: "touch", phase: "move", x: 1, y: 1 },
      { type: "touch", phase: "end", x: 1, y: 0 },
    ]);
  });

  it("keys while the canvas is focused: printable as text, Enter and arrows as key down/up, ⌘ shortcuts left alone", async () => {
    const { canvas } = await streaming();
    canvas.focus();
    fireEvent.keyDown(canvas, { key: "a", code: "KeyA" });
    fireEvent.keyDown(canvas, { key: "Enter", code: "Enter" });
    fireEvent.keyUp(canvas, { key: "Enter", code: "Enter" });
    fireEvent.keyDown(canvas, { key: "c", code: "KeyC", metaKey: true });
    expect(dev.input.mock.calls.map((c) => (c as unknown[])[1])).toEqual([
      { type: "text", text: "a" },
      { type: "key", code: "Enter", down: true },
      { type: "key", code: "Enter", down: false },
    ]);
  });

  it("Home, Lock, Volume and Rotate send their buttons; Rotate turns a quarter each click", async () => {
    await streaming();
    for (const name of ["Home", "Lock", "Volume up", "Volume down", "Rotate", "Rotate"]) await userEvent.click(screen.getByRole("button", { name }));
    expect(dev.input.mock.calls.map((c) => (c as unknown[])[1])).toEqual([
      { type: "button", button: "home" },
      { type: "button", button: "lock" },
      { type: "button", button: "volume_up" },
      { type: "button", button: "volume_down" },
      { type: "rotate", orientation: ROTATION[1] },
      { type: "rotate", orientation: ROTATION[2] },
    ]);
  });

  it("a hidden window closes the stream (the pause) and showing it again reopens", async () => {
    await streaming();
    let state: DocumentVisibilityState = "hidden";
    vi.spyOn(document, "visibilityState", "get").mockImplementation(() => state);
    act(() => void document.dispatchEvent(new Event("visibilitychange")));
    expect(dev.close).toHaveBeenCalledWith(9);
    expect(screen.getByText("Paused while hidden.")).toBeInTheDocument();
    state = "visible";
    act(() => void document.dispatchEvent(new Event("visibilitychange")));
    await waitFor(() => expect(dev.open).toHaveBeenCalledTimes(2));
  });

  it("a stream that ends says why and offers Reconnect; unmounting closes the stream", async () => {
    const { unmount } = await streaming();
    act(() => ended!("serve-sim exited"));
    expect(screen.getByRole("alert")).toHaveTextContent("The stream ended: serve-sim exited");
    await userEvent.click(screen.getByRole("button", { name: "Reconnect" }));
    await waitFor(() => expect(dev.open).toHaveBeenCalledTimes(2));
    unmount();
    expect(dev.close).toHaveBeenCalledWith(9);
  });

  it("normalize maps a point on the box into 0..1 and survives an empty box", () => {
    expect(normalize(60, 70, { left: 10, top: 20, width: 100, height: 100 })).toEqual({ x: 0.5, y: 0.5 });
    expect(normalize(5, 5, { left: 0, top: 0, width: 0, height: 0 })).toEqual({ x: 0, y: 0 });
  });
});
