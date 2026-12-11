"""Windows GUI benchmark; see ../../benchmarks.md. Uses disposable config only.

pip install asyncssh==2.24.1 psutil==7.2.2 PyYAML==6.0.3
Build: cargo build --release --locked --example benchmark_client
Run: python compare.py --app komando|wt|tabby|mobaxterm --mode startup|idle|throughput
"""
import argparse
import asyncio
import base64
import ctypes
from ctypes import wintypes
import hashlib
import json
import os
from pathlib import Path
import subprocess
import time
import uuid

import asyncssh
import psutil
import yaml

ROOT = Path(__file__).resolve().parents[3]
OUT = ROOT / "target" / "benchmark-2026-12-11"
OUT.mkdir(parents=True, exist_ok=True)
# Komando's default 1280 x 800 window gives this grid; Tabby's window is sized to match it and
# Windows Terminal is asked for it directly.
GRID = (107, 40)
TABBY_WINDOW = (900, 748)
# Built at Komando 1.0.0-rc1 with `cargo build --release --locked --bin komando --example benchmark_client`.
KOMANDO_EXE = ROOT / "target" / "release" / "komando.exe"
TABBY_EXE = Path(r"C:\Program Files\Tabby\Tabby.exe")
# The official portable (unpackaged) build, so its settings folder is disposable.
WT_DIR = ROOT / "target" / "wt-portable" / "terminal-1.25.3131.0"
OPENSSH = Path(r"C:\Windows\System32\OpenSSH\ssh.exe")
MOBAXTERM_EXE = Path(r"C:\Program Files (x86)\Mobatek\MobaXterm\MobaXterm.exe")
# MobaXterm's window, in physical pixels on the 100 % display, sized to give GRID with its
# default sidebar and status bar. It takes whole font points only (10.5 is read as 10), and
# at 10 pt its narrowest window with the sidebar is 108 columns, so 11 pt (14.7 px) is used.
MOBAXTERM_WINDOW = (1253, 1008)
MOBAXTERM_FONT_POINTS = 11
# On 2026-11-28 a 125 % display was primary and MobaXterm drew a 300-pixel sidebar 240 pixels
# wide. With only the 100 % display it draws 300 as 300, so 240 gives the same window and grid.
MOBAXTERM_SIDEBAR = 240
# MobaXterm's remote-monitoring bar (two rows) is shown under the active tab only, so its
# background tabs are two rows taller.
MOBAXTERM_BACKGROUND_GRID = (GRID[0], GRID[1] + 2)
USER32 = ctypes.WinDLL("user32", use_last_error=True)
DWM = ctypes.WinDLL("dwmapi")
CALLBACK = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
USER32.EnumWindows.argtypes = [CALLBACK, wintypes.LPARAM]
USER32.IsWindowVisible.argtypes = [wintypes.HWND]
USER32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
USER32.GetWindowRect.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.RECT)]
DWM.DwmGetWindowAttribute.argtypes = [wintypes.HWND, wintypes.DWORD, ctypes.c_void_p, wintypes.DWORD]


def window_class(hwnd):
    name = ctypes.create_unicode_buffer(256)
    USER32.GetClassNameW(hwnd, name, 256)
    return name.value


def windows(pid, class_name=None):
    found = []

    @CALLBACK
    def visit(hwnd, _):
        owner, rect, cloaked = wintypes.DWORD(), wintypes.RECT(), wintypes.DWORD()
        USER32.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        if owner.value == pid and USER32.IsWindowVisible(hwnd) and (
                class_name is None or window_class(hwnd) == class_name):
            USER32.GetWindowRect(hwnd, ctypes.byref(rect))
            DWM.DwmGetWindowAttribute(hwnd, 14, ctypes.byref(cloaked), 4)
            if not cloaked.value and rect.right - rect.left > 100 and rect.bottom - rect.top > 100:
                found.append([rect.right - rect.left, rect.bottom - rect.top])
        return True

    USER32.EnumWindows(visit, 0)
    return found


def processes(child):
    root = psutil.Process(child.pid)
    return [root, *root.children(recursive=True)]


def stop(child):
    try:
        owned = processes(child)
    except psutil.NoSuchProcess:
        return
    for proc in reversed(owned):
        try:
            proc.kill()
        except psutil.NoSuchProcess:
            pass
    psutil.wait_procs(owned, timeout=5)


def tabby_config(directory, port, key, sessions, width=TABBY_WINDOW[0], height=TABBY_WINDOW[1]):
    directory.mkdir(parents=True, exist_ok=True)
    public = key.export_public_key().decode().split()[1]
    digest = base64.b64encode(hashlib.sha256(base64.b64decode(public)).digest()).decode()
    config = {
        "version": 7,
        "enableWelcomeTab": False,
        "enableAnalytics": False,
        "enableAutomaticUpdates": False,
        "recoverTabs": False,
        "terminal": {"scrollbackLines": 100000, "fontSize": 14, "font": "Cascadia Mono"},
        "ssh": {"knownHosts": [{"host": "127.0.0.1", "port": port, "type": "ssh-ed25519", "digest": digest}]},
        "profiles": [{"id": f"ssh:bench-{i}", "name": f"Benchmark {i}", "type": "ssh", "options": {
            "host": "127.0.0.1", "port": port, "user": f"bench{i}", "auth": "publicKey",
            "privateKeys": [str(directory.parent / "client_ed25519")], "reuseSession": False,
        }} for i in range(sessions)],
    }
    (directory / "config.yaml").write_text(yaml.safe_dump(config), encoding="utf-8")
    (directory / "window.json").write_text(json.dumps({"windowBoundaries": {
        "x": 100, "y": 100, "width": width, "height": height}, "maximized": False}))


def wt_settings(directory, port, host_key, sessions):
    """Write the portable Windows Terminal's settings and a private OpenSSH config."""
    directory.mkdir(parents=True, exist_ok=True)
    known_hosts = directory / "known_hosts"
    known_hosts.write_text(f"[127.0.0.1]:{port} {host_key.export_public_key().decode().strip()}\n")
    ssh_config = directory / "ssh_config"
    ssh_config.write_text("\n".join([
        "Host bench*", "  HostName 127.0.0.1", "  User bench", f"  Port {port}",
        f"  UserKnownHostsFile {known_hosts.as_posix()}", "  GlobalKnownHostsFile none",
        "  StrictHostKeyChecking yes", "  IdentityAgent none", "  IdentitiesOnly yes",
        "  BatchMode yes", "  RequestTTY force", "  LogLevel ERROR", ""]))
    settings = WT_DIR / "settings"
    if settings.exists():
        for path in settings.iterdir():
            path.unlink()
    settings.mkdir(exist_ok=True)
    (WT_DIR / ".portable").write_text("")
    startup = "{6b0f4b3a-0000-4000-8000-000000000000}"
    profiles = [{"guid": startup, "name": "Startup", "commandline": r"%SystemRoot%\System32\cmd.exe"}]
    profiles += [{"guid": f"{{6b0f4b3a-0000-4000-8000-{i + 1:012d}}}", "name": f"Benchmark {i}",
                  "commandline": f'"{OPENSSH}" -F "{ssh_config}" bench{i}'} for i in range(sessions)]
    (settings / "settings.json").write_text(json.dumps({
        "defaultProfile": startup,
        # 107 x 40 is the grid Komando's default window gives; 10.5 pt is 14 px at 100 % scale.
        "initialCols": GRID[0], "initialRows": GRID[1],
        "firstWindowPreference": "defaultProfile",
        "profiles": {"defaults": {"font": {"face": "Cascadia Mono", "size": 10.5}, "historySize": 100000,
                                  "closeOnExit": "never"},
                     "list": profiles},
    }, indent=2))


def monitors():
    """Each display's physical rectangle and DPI, in Windows' enumeration order."""
    class Info(ctypes.Structure):
        _fields_ = [("size", wintypes.DWORD), ("rect", wintypes.RECT), ("work", wintypes.RECT),
                    ("flags", wintypes.DWORD)]
    visit_type = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HMONITOR, wintypes.HDC,
                                    ctypes.POINTER(wintypes.RECT), wintypes.LPARAM)
    found = []

    @visit_type
    def visit(monitor, _dc, _rect, _):
        info, dpi_x, dpi_y = Info(), wintypes.UINT(), wintypes.UINT()
        info.size = ctypes.sizeof(Info)
        USER32.GetMonitorInfoW(monitor, ctypes.byref(info))
        ctypes.windll.shcore.GetDpiForMonitor(monitor, 0, ctypes.byref(dpi_x), ctypes.byref(dpi_y))
        r = info.rect
        found.append({"rect": (r.left, r.top, r.right, r.bottom), "dpi": dpi_x.value})
        return True

    USER32.SetThreadDpiAwarenessContext.restype = ctypes.c_void_p
    USER32.SetThreadDpiAwarenessContext.argtypes = [ctypes.c_void_p]
    previous = USER32.SetThreadDpiAwarenessContext(ctypes.c_void_p(-4))  # per-monitor v2
    try:
        USER32.EnumDisplayMonitors(None, None, visit, 0)
    finally:
        USER32.SetThreadDpiAwarenessContext(ctypes.c_void_p(previous))
    return found


def mobaxterm_session(port, i):
    """A bookmark with the fields of MobaXterm's default new SSH session (as in its exports),
    pointing at the fixture, with Cascadia Mono instead of MobaXterm's own font."""
    fields = ["0", "127.0.0.1", str(port), f"bench{i}", "", "-1", "0", "", "", "", "", "0", "-1", "0", "",
              "", "-1", "-1", "0", "0", "", "1080", "", "0", "0", "1", "", "0", "", "", "", "0", "-1", "-1",
              "0", "", "", "0", ""]
    terminal = ["Cascadia Mono", str(MOBAXTERM_FONT_POINTS), "0", "0", "-1", "15", "236,236,236",
                "30,30,30", "180,180,192", "0", "-1", "0", "", "xterm", "-1", "0", "_Std_Colors_0_", "80",
                "24", "0", "1", "-1", "<none>", "", "0", "0", "-1", "0", ""]
    return f"Benchmark {i}=#109#{'%'.join(fields)}#{'%'.join(terminal)}#0# #-1"


def mobaxterm_config(directory, port, host_key, sessions, width=MOBAXTERM_WINDOW[0],
                     height=MOBAXTERM_WINDOW[1]):
    """Write a disposable MobaXterm.ini, used with `-i`; MobaXterm's home and / go next to it."""
    directory.mkdir(parents=True, exist_ok=True)
    blob = base64.b64decode(host_key.export_public_key().split()[1])
    fingerprint = ":".join(f"{b:02x}" for b in hashlib.sha256(blob).digest())
    displays = monitors()
    # MobaXterm keeps one window position per display layout. Place it on the 100 % display
    # the other applications were measured on.
    left, top, _, _ = next((m for m in displays if m["dpi"] == 96), displays[0])["rect"]
    layout = "_".join(f"{m['rect'][2] - m['rect'][0]}_{m['rect'][3] - m['rect'][1]}" for m in displays)
    lines = ["[Misc]", "PasswordsInRegistry=0", "LocalShell=Bash (64 bit)",
             f"SlashDir={directory / 'slash'}", f"HomeDir={directory / 'home'}", "",
             "[Bookmarks]", "SubRep=", "ImgNum=42", *(mobaxterm_session(port, i) for i in range(sessions)), "",
             "[SSH_Hostkeys]", f"sha256-ssh-ed25519@{port}:127.0.0.1={fingerprint}", "",
             f"[WindowPos_{os.environ['COMPUTERNAME']}_{layout}]", "CompactMode=0",
             f"MonitorCount={len(displays)}", f"Left={left + 100}", f"Top={top + 100}", f"Width={width}",
             f"Height={height}", "Maximized=0", "SidebarVisible=1", f"SidebarWidth={MOBAXTERM_SIDEBAR}", ""]
    ini = directory / "MobaXterm.ini"
    ini.write_bytes("\r\n".join(lines).encode("cp1252"))
    return ini


def launch(app, mode, directory, port, host_key, sessions):
    env = os.environ.copy()
    if app == "wt":
        wt_settings(directory, port, host_key, sessions)
        command = [str(WT_DIR / "WindowsTerminal.exe")]
        for i in range(sessions):
            command += ([";"] if i else []) + ["nt", "-p", f"Benchmark {i}"]
        with open(directory.parent / f"{app}-{mode}-{directory.name}.log", "wb") as log:
            return subprocess.Popen(command, env=env, stdout=log, stderr=log, creationflags=subprocess.CREATE_NO_WINDOW)
    if app == "komando":
        command = [str(ROOT / "target/release/examples/benchmark_client.exe"), str(directory),
                   str(directory.parent / "client_ed25519"), str(directory.parent / "host_ed25519.pub"),
                   str(port), str(sessions)]
    elif app == "mobaxterm":
        ini = mobaxterm_config(directory, port, host_key, sessions)
        command = [str(MOBAXTERM_EXE), "-i", str(ini), "-bookmark", "Benchmark 0"]
    else:
        tabby_config(directory, port, host_key, sessions)
        env["TABBY_CONFIG_DIRECTORY"] = str(directory)
        command = [str(TABBY_EXE), f"--user-data-dir={directory}"]
        if mode != "startup":
            command += ["profile", "Benchmark 0"]
    with open(directory.parent / f"{app}-{mode}-{directory.name}.log", "wb") as log:
        return subprocess.Popen(command, env=env, stdout=log, stderr=log, creationflags=subprocess.CREATE_NO_WINDOW)


class Server(asyncssh.SSHServer):
    def begin_auth(self, username):
        return False


def logline(i):
    m = i % 16
    color, level = ("31", "ERROR") if m == 0 else ("33", "WARN ") if m in (1, 2) else ("35", "DEBUG") if m == 3 else ("32", "INFO ")
    service = ["api", "worker", "auth", "billing", "scheduler"][i % 5]
    return (f"\x1b[2m2026-11-13 {(i // 3600000) % 24:02}:{(i // 60000) % 60:02}:{(i // 1000) % 60:02}.{i % 1000:03}\x1b[0m "
            f"\x1b[{color}m{level}\x1b[0m \x1b[36m{service:<9}\x1b[0m GET /api/items/{i % 100000} "
            f"{500 if m == 0 else 200} in {i % 997}ms\r\n")


async def main(args):
    directory = OUT / f"{args.app}-{args.mode}-{uuid.uuid4().hex[:8]}"
    directory.mkdir()
    host_key = asyncssh.generate_private_key("ssh-ed25519")
    client_key = asyncssh.generate_private_key("ssh-ed25519")
    (directory / "client_ed25519").write_bytes(client_key.export_private_key())
    (directory / "host_ed25519.pub").write_bytes(host_key.export_public_key())
    connected, measurements, errors, shells, side_channels = [], [], [], [], []
    blocks = []
    if args.mode == "throughput":
        blocks = ["".join(logline(i) for i in range(start, min(start + 600, args.lines))).encode()
                  for start in range(0, args.lines, 600)]

    async def shell(proc):
        if proc.get_terminal_type() is None:
            # MobaXterm's default remote monitoring and SSH browser run commands on extra
            # channels next to each Session. They are held open without output and are not
            # counted as Sessions.
            side_channels.append(proc.command)
            try:
                await proc.stdin.read()
            except (asyncssh.Error, asyncio.IncompleteReadError, ConnectionError):
                pass
            return
        shells.append(proc)
        connected.append({"user": proc.get_extra_info("username"), "terminal": proc.get_terminal_size()})
        print(json.dumps({"connected": connected[-1]}), flush=True)
        try:
            if args.mode != "throughput":
                proc.stdout.write(b"\r\nLoopback benchmark ready.\r\n$ ")
                while True:
                    try:
                        if not await proc.stdin.read(4096):
                            break
                    except asyncssh.TerminalSizeChanged:
                        continue
                return
            for run in range(args.runs):
                await asyncio.sleep(3)
                connected[0]["terminal"] = proc.get_terminal_size()
                if proc.get_terminal_size()[:2] != GRID:
                    raise RuntimeError(f"expected {GRID[0]} x {GRID[1]} terminal, got {proc.get_terminal_size()}")
                start = time.perf_counter()
                for block in blocks:
                    proc.stdout.write(block)
                    await proc.stdout.drain()
                sent = time.perf_counter() - start
                proc.stdout.write(b"\x1b[6n")
                buf = b""
                async with asyncio.timeout(60):
                    while not buf.endswith(b"R"):
                        try:
                            data = await proc.stdin.read(64)
                        except asyncssh.TerminalSizeChanged:
                            continue
                        if not data:
                            raise RuntimeError("terminal disconnected before cursor reply")
                        buf += data
                elapsed = time.perf_counter() - start
                row = {"run": run + 1, "seconds": elapsed, "sent_seconds": sent,
                       "bytes": sum(map(len, blocks)), "cursor_reply": buf.decode("ascii", "replace")}
                measurements.append(row)
                print(json.dumps(row), flush=True)
            await proc.stdin.read()
        except (asyncssh.Error, asyncio.IncompleteReadError):
            pass
        except Exception as exc:
            errors.append(repr(exc))

    server = await asyncssh.create_server(Server, "127.0.0.1", 0, server_host_keys=[host_key],
                                         process_factory=shell, encoding=None, line_editor=False)
    port = server.get_port()
    result = {"app": args.app, "mode": args.mode, "sessions": args.sessions, "server": asyncssh.__version__,
              "runs": [], "connections": connected, "errors": errors}
    if args.app == "mobaxterm":
        result["side_channels"] = side_channels
    child = None
    try:
        if args.mode == "startup":
            config_dir = directory / "config"
            if args.app == "tabby":
                tabby_config(config_dir, port, host_key, 0, width=1280, height=800)
            elif args.app == "wt":
                wt_settings(config_dir, port, host_key, 0)
            elif args.app == "mobaxterm":
                mobaxterm_config(config_dir, port, host_key, 0, width=1280, height=800)
            else:
                config_dir.mkdir()
                (config_dir / "settings.toml").write_text("check_for_updates = false\n")
            # One discarded launch warms each app's own caches before the timed launches.
            for i in range(-1, args.runs):
                env = os.environ.copy()
                env["KOMANDO_HOME"] = str(config_dir)
                env["TABBY_CONFIG_DIRECTORY"] = str(config_dir)
                command = {"komando": [str(KOMANDO_EXE)], "wt": [str(WT_DIR / "WindowsTerminal.exe")],
                           "tabby": [str(TABBY_EXE), f"--user-data-dir={config_dir}"],
                           "mobaxterm": [str(MOBAXTERM_EXE), "-i", str(config_dir / "MobaXterm.ini")]}[args.app]
                # MobaXterm shows a small splash form first (while it unpacks on a cold start);
                # the timer stops at its main window.
                main_window = "TMobaXtermForm" if args.app == "mobaxterm" else None
                with open(directory / f"startup-{i}.log", "wb") as logfile:
                    start = time.perf_counter()
                    child = subprocess.Popen(command, env=env, stdout=logfile, stderr=logfile,
                                             creationflags=subprocess.CREATE_NO_WINDOW)
                    while time.perf_counter() - start < 30:
                        rects = windows(child.pid, main_window)
                        if rects:
                            row = {"milliseconds": (time.perf_counter() - start) * 1000, "windows": rects}
                            if i >= 0:
                                result["runs"].append(row)
                                print(json.dumps(row), flush=True)
                            break
                        if child.poll() is not None:
                            raise RuntimeError(f"app exited: {child.returncode}")
                        await asyncio.sleep(0.005)
                    else:
                        raise TimeoutError("no visible window")
                    await asyncio.sleep(3)
                    stop(child)
                    child = None
                    await asyncio.sleep(1)
        else:
            child = launch(args.app, args.mode, directory / "config", port, host_key, args.sessions)
            deadline = time.perf_counter() + 40
            while len(connected) < args.sessions:
                if time.perf_counter() > deadline:
                    raise TimeoutError(f"only {len(connected)}/{args.sessions} sessions connected")
                if child.poll() is not None:
                    raise RuntimeError(f"app exited: {child.returncode}")
                if args.app == "tabby" and len(connected) and len(connected) < args.sessions:
                    # CLI asks the existing isolated instance to open the next built-in SSH tab.
                    i = len(connected)
                    env = os.environ.copy()
                    env["TABBY_CONFIG_DIRECTORY"] = str(directory / "config")
                    request = subprocess.Popen([str(TABBY_EXE),
                        f"--user-data-dir={directory / 'config'}", "profile", f"Benchmark {i}"], env=env,
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, creationflags=subprocess.CREATE_NO_WINDOW)
                    while request.poll() is None:
                        await asyncio.sleep(0.1)
                    await asyncio.sleep(1)
                if args.app == "mobaxterm" and len(connected) and len(connected) < args.sessions:
                    # A second MobaXterm hands the bookmark to the running one, which opens it
                    # from its own disposable ini, and exits. With `-i` the handoff is ignored.
                    request = subprocess.Popen([str(MOBAXTERM_EXE), "-bookmark", f"Benchmark {len(connected)}"])
                    while request.poll() is None:
                        await asyncio.sleep(0.1)
                    await asyncio.sleep(1)
                await asyncio.sleep(0.1)
            if args.mode == "idle":
                await asyncio.sleep(10)
                for i, proc in enumerate(shells):
                    connected[i]["terminal"] = proc.get_terminal_size()
                    background = args.app == "mobaxterm" and i < len(shells) - 1
                    if proc.get_terminal_size()[:2] != GRID and not (
                            background and proc.get_terminal_size()[:2] == MOBAXTERM_BACKGROUND_GRID):
                        raise RuntimeError(f"expected {GRID[0]} x {GRID[1]} terminal, got {proc.get_terminal_size()}")
                if errors or any(proc.stdin.at_eof() for proc in shells):
                    raise RuntimeError(f"idle shell closed: {errors}")
                for _ in range(5):
                    procs = processes(child)
                    usage = [p.memory_full_info().uss for p in procs]
                    sample = {"private_working_set_bytes": sum(usage),
                              "process_count": len(procs), "windows": windows(child.pid),
                              "processes": [p.name() for p in procs]}
                    if args.app == "mobaxterm":
                        sample["process_bytes"] = usage
                    result["runs"].append(sample)
                    print(json.dumps(sample), flush=True)
                    await asyncio.sleep(1)
            else:
                # MobaXterm takes about 40 s per run.
                deadline = time.perf_counter() + max(240, 60 * args.runs)
                while len(measurements) < args.runs and not errors:
                    if time.perf_counter() > deadline:
                        raise TimeoutError("throughput did not finish")
                    await asyncio.sleep(0.1)
                result["runs"] = measurements
                if errors:
                    raise RuntimeError(errors)
    finally:
        if child:
            stop(child)
        server.close()
        await server.wait_closed()
        (directory / "results.json").write_text(json.dumps(result, indent=2))
        print(f"Results: {directory / 'results.json'}", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--app", choices=["komando", "wt", "tabby", "mobaxterm"], required=True)
    parser.add_argument("--mode", choices=["startup", "idle", "throughput"], required=True)
    parser.add_argument("--sessions", type=int, default=1)
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--lines", type=int, default=1_000_000)
    asyncio.run(main(parser.parse_args()))
