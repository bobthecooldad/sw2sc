"""The vault window: a small local web app (standard library only).

`python -m sw2sc gui` serves the page on 127.0.0.1 and opens it in the browser. Only this
PC can reach it, and every request must carry a token made for this run. The Browse buttons
open the system's folder dialog on Windows (through PowerShell), macOS (through osascript)
and Linux (through zenity or kdialog).
"""
from __future__ import annotations

import glob
import html
import json
import os
import plistlib
import secrets
import shutil
import tempfile
import subprocess
import sys
import threading
import webbrowser
from pathlib import Path
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

from . import __version__, folders, roles, vault, workflow

PAGE = os.path.join(os.path.dirname(__file__), "gui.html")
SETTINGS = os.path.join(os.path.expanduser("~"), ".sw2sc-gui.json")
MAX_BODY = 1 << 16
FLATPAK_ID = "io.tangencylabs.solidcraft"
NO_DIALOG = "No folder dialog was found. Install zenity or kdialog, or type the folder's path."


# The title and start folder are passed as arguments, never pasted into the script.
_MAC_PICK = """on run argv
    set promptText to item 1 of argv
    set startPath to item 2 of argv
    activate
    if startPath is "" then
        set chosen to choose folder with prompt promptText
    else
        set startFolder to POSIX file startPath
        set chosen to choose folder with prompt promptText default location startFolder
    end if
    return POSIX path of chosen
end run"""


def _pick_folder_mac(title: str, start: str) -> str | None:
    start = os.path.expanduser(start) if start else ""
    start = os.path.abspath(start) if start and os.path.isdir(start) else ""
    try:
        r = subprocess.run(["osascript", "-e", _MAC_PICK, title, start], capture_output=True, timeout=600)
    except (OSError, subprocess.TimeoutExpired):
        return None
    if r.returncode != 0:
        if b"-128" not in r.stderr:  # -128 is Cancel; show anything else in the Terminal
            print("Folder dialog failed: " + r.stderr.decode("utf-8", "replace").strip(), file=sys.stderr)
        return None
    out = r.stdout.decode("utf-8", "replace").rstrip("\r\n")
    return (out.rstrip("/") or "/") if out else None


def _linux_dialog() -> str | None:
    """zenity or kdialog, whichever suits the desktop and is installed."""
    names = ["zenity", "kdialog"]
    if "KDE" in os.environ.get("XDG_CURRENT_DESKTOP", "").upper():
        names.reverse()
    return next((found for found in map(shutil.which, names) if found), None)


def dialog_problem() -> str | None:
    """Why no folder dialog can be shown, in words for a person. None when one can."""
    if sys.platform == "darwin" or os.name == "nt" or _linux_dialog():
        return None
    return NO_DIALOG


def _pick_folder_linux(title: str, start: str) -> str | None:
    tool = _linux_dialog()
    if not tool:
        return None
    start = os.path.expanduser(start) if start else ""
    start = os.path.abspath(start) if start and os.path.isdir(start) else ""
    if os.path.basename(tool) == "kdialog":
        command = [tool, "--title", title, "--getexistingdirectory", start or os.path.expanduser("~")]
    else:
        command = [tool, "--file-selection", "--directory", "--title=" + title]
        if start:
            command.append("--filename=" + os.path.join(start, ""))  # the slash opens the folder itself
    try:
        r = subprocess.run(command, capture_output=True, timeout=600)
    except (OSError, subprocess.TimeoutExpired):
        return None
    if r.returncode != 0:
        error = r.stderr.decode("utf-8", "replace").strip()
        if error and (r.returncode != 1 or "display" in error.lower()):  # 1 alone is Cancel
            print("Folder dialog failed: " + error, file=sys.stderr)
        return None
    out = r.stdout.decode("utf-8", "replace").rstrip("\r\n")
    return (out.rstrip("/") or "/") if out else None


def pick_folder(title: str, start: str = "") -> str | None:
    """The system's folder dialog. None when cancelled or unavailable."""
    if sys.platform == "darwin":
        return _pick_folder_mac(title, start)
    if os.name != "nt":
        return _pick_folder_linux(title, start)
    start = start if start and os.path.isdir(start) else ""
    script = (
        "Add-Type -AssemblyName System.Windows.Forms;"
        "$o = New-Object System.Windows.Forms.Form -Property @{TopMost=$true; ShowInTaskbar=$false};"
        "$d = New-Object System.Windows.Forms.FolderBrowserDialog;"
        "$d.Description = $env:SW2SC_TITLE; $d.ShowNewFolderButton = $true;"
        "if ($env:SW2SC_START) { $d.SelectedPath = $env:SW2SC_START };"
        "if ($d.ShowDialog($o) -eq 'OK') { [Console]::OutputEncoding = [Text.Encoding]::UTF8; $d.SelectedPath }"
    )
    env = dict(os.environ, SW2SC_TITLE=title, SW2SC_START=start)
    try:
        r = subprocess.run(["powershell", "-NoProfile", "-STA", "-Command", script],
                           capture_output=True, env=env, timeout=600)
    except (OSError, subprocess.TimeoutExpired):
        return None
    out = r.stdout.decode("utf-8", "replace").strip()
    return out or None


_VERSIONS: dict[str, tuple] = {}


def app_version(exe: str) -> tuple:
    """The app's file version, as numbers ((0,) when unknown). Read once per file and date."""
    key = f"{exe}|{os.path.getmtime(exe) if os.path.exists(exe) else 0}"
    if key not in _VERSIONS:
        v = ""
        if sys.platform == "darwin" and exe.endswith(".app"):
            try:
                with open(os.path.join(exe, "Contents", "Info.plist"), "rb") as fh:
                    v = str(plistlib.load(fh).get("CFBundleShortVersionString", ""))
            except Exception:  # noqa: BLE001 - an unreadable bundle just has no known version
                v = ""
        elif os.name == "nt":
            try:
                r = subprocess.run(["powershell", "-NoProfile", "-Command",
                                    "(Get-Item -LiteralPath $env:SW2SC_EXE).VersionInfo.ProductVersion"],
                                   capture_output=True, timeout=30, env=dict(os.environ, SW2SC_EXE=exe))
                v = r.stdout.decode("utf-8", "replace").strip()
            except (OSError, subprocess.TimeoutExpired):
                v = ""
        nums = tuple(int(x) for x in v.split("+")[0].split("-")[0].split(".") if x.isdigit())
        _VERSIONS[key] = nums or (0,)
    return _VERSIONS[key]


def _mac_bundle(path: str) -> str | None:
    """The SolidCraft.app that `path` is, or is inside. None when it isn't a usable app."""
    p = os.path.realpath(os.path.expanduser(path))
    while p != os.path.dirname(p):
        if p.endswith(".app"):
            return p if os.path.isfile(os.path.join(p, "Contents", "MacOS", "SolidCraft")) else None
        p = os.path.dirname(p)
    return None


def _find_solidcraft_mac() -> str | None:
    configured = load_settings().get("solidcraft")
    if isinstance(configured, str) and _mac_bundle(configured):
        return _mac_bundle(configured)
    found = []
    for folder in ("/Applications", os.path.expanduser("~/Applications")):
        found += sorted(glob.glob(os.path.join(folder, "SolidCraft*.app")))
    cli = shutil.which("solidcraft-cli")  # a link into the app, wherever the app was put
    if cli:
        found.append(cli)
    apps = [a for a in map(_mac_bundle, found) if a]
    return max(apps, key=app_version) if apps else None


def _appimage_from_wrapper() -> str | None:
    """The AppImage that SolidCraft's ~/.local/bin/solidcraft-cli wrapper starts, if there is one."""
    folder = os.environ.get("XDG_BIN_HOME") or os.path.expanduser("~/.local/bin")
    try:
        with open(os.path.join(folder, "solidcraft-cli"), "rb") as fh:
            text = fh.read(4096).decode("utf-8", "replace")
    except OSError:
        return None
    if "written by the SolidCraft AppImage" not in text:
        return None
    for line in text.splitlines():
        if line.startswith('app="') and line.endswith('"') and os.path.isfile(line[5:-1]):
            return line[5:-1]
    return None


def _flatpak_solidcraft() -> str | None:
    """"flatpak:<id>" when SolidCraft is installed as a Flatpak."""
    flatpak = shutil.which("flatpak")
    if not flatpak:
        return None
    try:
        r = subprocess.run([flatpak, "info", FLATPAK_ID], capture_output=True, timeout=30)
    except (OSError, subprocess.TimeoutExpired):
        return None
    return "flatpak:" + FLATPAK_ID if r.returncode == 0 else None


def find_solidcraft() -> str | None:
    """The SolidCraft desktop app. The setting `solidcraft` in the settings file wins;
    otherwise the newest of the copies found on the PATH and in the usual places (an install,
    or a build in C:\\dev\\solidcraft). On macOS it is the SolidCraft.app bundle. On Linux a
    package, Snap or AppImage is found, then a Flatpak (returned as "flatpak:<id>")."""
    if sys.platform == "darwin":
        return _find_solidcraft_mac()
    configured = load_settings().get("solidcraft")
    if isinstance(configured, str) and os.path.isfile(configured):
        return configured
    local = os.environ.get("LOCALAPPDATA", "")
    found = []
    linux = () if os.name == "nt" else ("/usr/bin/solidcraft", "/usr/local/bin/solidcraft",
                                        "/snap/bin/solidcraft", _appimage_from_wrapper())
    for c in (shutil.which("solidcraft"), *linux,
              os.path.join(local, "Programs", "SolidCraft", "solidcraft.exe"),
              os.path.join(os.environ.get("ProgramFiles", r"C:\Program Files"), "SolidCraft", "solidcraft.exe"),
              r"C:\dev\solidcraft\target\release\solidcraft.exe"):
        if c and os.path.isfile(c) and os.path.normcase(os.path.abspath(c)) not in {os.path.normcase(os.path.abspath(f)) for f in found}:
            found.append(c)
    if not found:
        return None if os.name == "nt" else _flatpak_solidcraft()
    return max(found, key=app_version)


def control_dir() -> str | None:
    r"""Where a running SolidCraft app writes its control port and token (docs/control-protocol.md
    in SolidCraft): %LOCALAPPDATA%\SolidCraft\control, or SOLIDCRAFT_CONTROL_DIR."""
    custom = os.environ.get("SOLIDCRAFT_CONTROL_DIR")
    if custom:
        return custom
    local = os.environ.get("LOCALAPPDATA")
    return os.path.join(local, "SolidCraft", "control") if local else None


def open_in_running_solidcraft(path: str, timeout: float = 60.0) -> bool:
    """Ask a SolidCraft window that is already open to open `path` (F-029), through its
    localhost control channel. SolidCraft puts it in a tab of its own unless the window shows
    a blank design, and a design already open comes forward in its tab, so nothing unsaved is
    replaced. False when no window answers (none running, an older app, the channel off)."""
    import socket
    folder = control_dir()
    if not folder:
        return False
    try:
        with open(os.path.join(folder, "current.port"), encoding="utf-8") as fh:
            port = int(fh.read(64).strip())
        with open(os.path.join(folder, f"{port}.token"), encoding="utf-8") as fh:
            token = fh.read(256).strip()
    except (OSError, ValueError):
        return False
    if not token or not 0 < port < 65536:
        return False
    request = {"id": 1, "method": "engine.execute", "token": token,
               "params": {"command": "doc.open", "params": {"path": os.path.abspath(path)}}}
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=2) as conn:
            conn.settimeout(timeout)  # answered once the file has loaded
            conn.sendall((json.dumps(request) + "\n").encode("utf-8"))
            reply = b""
            while not reply.endswith(b"\n") and len(reply) < (1 << 20):
                chunk = conn.recv(65536)
                if not chunk:
                    break
                reply += chunk
    except OSError:
        return False
    try:
        answer = json.loads(reply.decode("utf-8", "replace").strip().splitlines()[0])
    except (ValueError, IndexError):
        return False
    if answer.get("ok"):
        return True
    error = str(answer.get("error", ""))
    if error.startswith("unauthorized") or "unknown method" in error:
        return False  # a stale token file or an app that can't do this: start a window instead
    raise RuntimeError("SolidCraft couldn't open it: " + error)


def _open_in_solidcraft_mac(path: str) -> None:
    """Through `open`, which hands the file to a running SolidCraft (or starts it) and brings
    it forward. With "reuse_window" off, a new instance is started."""
    app = find_solidcraft()
    if not app:
        raise FileNotFoundError("SolidCraft isn't installed or wasn't found. Set \"solidcraft\" to the path of "
                                "SolidCraft.app in " + SETTINGS)
    path = os.path.abspath(path)
    if load_settings().get("reuse_window", True):
        command = ["open", "-a", app, path]
    else:
        command = ["open", "-n", "-a", app, "--args", "--new-instance", path]
    try:
        r = subprocess.run(command, capture_output=True, timeout=60)
    except subprocess.TimeoutExpired:
        raise OSError("macOS didn't answer when asked to open SolidCraft.") from None
    if r.returncode != 0:
        raise OSError("SolidCraft couldn't open it: " + r.stderr.decode("utf-8", "replace").strip())


def open_in_solidcraft(path: str) -> None:
    if sys.platform == "darwin":
        return _open_in_solidcraft_mac(path)
    if load_settings().get("reuse_window", True) and open_in_running_solidcraft(path):
        return
    exe = find_solidcraft()
    if not exe:
        raise FileNotFoundError("SolidCraft isn't installed or wasn't found. Set \"solidcraft\" to its path in "
                                + SETTINGS)
    flags = getattr(subprocess, "DETACHED_PROCESS", 0) | getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0)
    command = [exe]
    if exe.startswith("flatpak:"):
        command = ["flatpak", "run", exe.split(":", 1)[1]]
    if os.name != "nt" and not load_settings().get("reuse_window", True):
        command.append("--new-instance")  # otherwise SolidCraft hands the file to a running window
    # its own process: closing the vault window leaves SolidCraft open
    subprocess.Popen(command + [os.path.abspath(path)], cwd=os.path.dirname(path) or None, creationflags=flags,
                     start_new_session=os.name != "nt",  # Ctrl+C here doesn't reach it
                     stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, close_fds=True)


def _show_linux(target: str) -> bool:
    """Select a file through the desktop's file manager service; failing that, and for a folder,
    open the folder with xdg-open."""
    if os.path.isfile(target):
        gdbus = shutil.which("gdbus")
        if gdbus:
            try:
                r = subprocess.run([gdbus, "call", "--session", "--dest", "org.freedesktop.FileManager1",
                                    "--object-path", "/org/freedesktop/FileManager1",
                                    "--method", "org.freedesktop.FileManager1.ShowItems",
                                    "['" + Path(target).as_uri() + "']", ""], capture_output=True, timeout=10)
                if r.returncode == 0:
                    return True
            except (OSError, subprocess.TimeoutExpired):
                pass
        target = os.path.dirname(target)
    try:
        opener = subprocess.Popen(["xdg-open", target], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                  stderr=subprocess.DEVNULL, start_new_session=True)
    except OSError:
        return False
    try:
        return opener.wait(timeout=2) == 0
    except subprocess.TimeoutExpired:  # still running: it is the file manager itself
        return True


def show_in_file_manager(target: str) -> bool:
    """Show a file or folder in the system's file manager. False when it can't be shown."""
    if not target or not os.path.exists(target):
        return False
    if sys.platform == "darwin":
        target = os.path.abspath(target)
        # open a plain folder; select a file, or a folder with an extension (`open` could run an app)
        plain = os.path.isdir(target) and not os.path.splitext(target)[1]
        try:
            r = subprocess.run(["open", target] if plain else ["open", "-R", target],
                               capture_output=True, timeout=30)
        except (OSError, subprocess.TimeoutExpired):
            return False
        return r.returncode == 0
    if os.name != "nt":
        return _show_linux(os.path.abspath(target))
    if os.path.isfile(target):
        subprocess.Popen(["explorer", "/select,", os.path.normpath(target)])
    else:
        os.startfile(target)  # noqa: S606 - a folder the user chose
    return True


def page_words() -> dict[str, str]:
    """The page's wording that depends on the system: example paths and names."""
    if os.name == "nt":
        return {"__SOURCE_EXAMPLE__": r"D:\CAD\Projects", "__VAULT_EXAMPLE__": r"D:\Vault",
                "__FILE_MANAGER__": "Explorer", "__COMPUTER__": "PC"}
    mac = sys.platform == "darwin"
    home = os.path.expanduser("~").rstrip("/")
    return {"__SOURCE_EXAMPLE__": home + "/CAD/Projects", "__VAULT_EXAMPLE__": home + "/CAD/Vault",
            "__FILE_MANAGER__": "Finder" if mac else "file manager", "__COMPUTER__": "Mac" if mac else "computer"}


class Job:
    """One import running in the background, with its log."""

    def __init__(self):
        self.lines: list[str] = []
        self.running = False
        self.result: dict | None = None
        self.lock = threading.Lock()

    def log(self, msg: str) -> None:
        with self.lock:
            self.lines.append(str(msg))

    def start(self, source: str, target: str, originals: bool, git: bool, subassemblies: bool,
              other: bool = True) -> None:
        with self.lock:
            if self.running:
                raise ValueError("an import is already running")
            self.lines, self.result, self.running = [], None, True

        def work():
            try:
                self.log(f"Importing {source}")
                self.log(f"into {target}")
                r = vault.import_tree(source, target, originals, git, self.log, subassemblies, other)
                res = {"ok": True, "converted": r.converted, "unchanged": r.unchanged, "copied": r.copied,
                       "removed": r.removed, "failed": [list(x) for x in r.failed], "warnings": r.warnings,
                       "commit": r.commit}
                self.log(f"Done: {r.converted} converted, {r.unchanged} unchanged, {r.copied} other files copied, "
                         f"{r.removed} removed, {len(r.failed)} failed.")
            except Exception as e:  # shown in the window, never a crash
                res = {"ok": False, "error": f"{type(e).__name__}: {e}"}
                self.log(f"Stopped: {res['error']}")
            with self.lock:
                self.result, self.running = res, False
        threading.Thread(target=work, daemon=True).start()

    def state(self, since: int) -> dict:
        with self.lock:
            return {"running": self.running, "lines": self.lines[since:], "next": len(self.lines), "result": self.result}


def load_settings() -> dict:
    try:
        with open(SETTINGS, encoding="utf-8") as fh:
            d = json.load(fh)
        return d if isinstance(d, dict) else {}
    except (OSError, ValueError):
        return {}


def save_settings(d: dict) -> None:
    keep = load_settings()
    keep.update({k: d[k] for k in ("source", "vault") if isinstance(d.get(k), str)})
    try:
        with open(SETTINGS, "w", encoding="utf-8") as fh:
            json.dump({k: v for k, v in keep.items()
                       if (k in ("source", "vault", "solidcraft") and isinstance(v, str))
                       or (k == "reuse_window" and isinstance(v, bool))}, fh)
    except OSError:
        pass


def make_handler(token: str, job: Job):
    class Handler(BaseHTTPRequestHandler):
        server_version = "sw2sc"

        def log_message(self, *_):
            pass

        def _send(self, code: int, body: bytes, ctype: str) -> None:
            self.send_response(code)
            self.send_header("Content-Type", ctype)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.send_header("X-Content-Type-Options", "nosniff")
            self.send_header("Referrer-Policy", "no-referrer")
            self.end_headers()
            self.wfile.write(body)

        def _json(self, obj, code: int = 200) -> None:
            self._send(code, json.dumps(obj).encode("utf-8"), "application/json; charset=utf-8")

        def _allowed(self) -> bool:
            host = (self.headers.get("Host") or "").split(":")[0]
            if host not in ("127.0.0.1", "localhost"):
                return False
            return secrets.compare_digest(self.headers.get("X-Token", ""), token)

        def do_GET(self):
            u = urlparse(self.path)
            if u.path == "/":
                q = parse_qs(u.query)
                if q.get("t", [""])[0] != token:
                    return self._send(403, b"Open the link sw2sc printed.", "text/plain")
                with open(PAGE, "rb") as fh:
                    page = fh.read().replace(b"__TOKEN__", token.encode()).replace(b"__VERSION__", __version__.encode())
                for mark, words in page_words().items():
                    page = page.replace(mark.encode(), html.escape(words).encode())
                return self._send(200, page, "text/html; charset=utf-8")
            if not self._allowed():
                return self._json({"error": "not allowed"}, 403)
            q = parse_qs(u.query)
            if u.path == "/api/settings":
                return self._json(load_settings())
            if u.path == "/api/job":
                return self._json(job.state(int(q.get("since", ["0"])[0] or 0)))
            if u.path == "/api/vault":
                path = q.get("path", [""])[0]
                index = os.path.join(path, vault.INDEX)
                if not path or not os.path.isfile(index):
                    return self._json({"error": "no vault here yet"}, 404)
                with open(index, encoding="utf-8") as fh:
                    data = json.load(fh)
                data["history"] = _history(path)
                exe = find_solidcraft()
                data["solidcraft"] = ".".join(map(str, app_version(exe))) if exe else ""
                data["workflow"] = workflow.status(path)
                try:
                    data["folders"] = folders.view(path)
                except folders.FolderError as e:
                    data["folders"] = {"folders": [], "items": {}, "error": str(e)}
                try:
                    data["access"] = roles.describe(path, roles.identity())
                except roles.RolesError as e:
                    data["access"] = {"user": roles.identity(), "open": False, "admin": False, "approver": False,
                                      "roles": None, "error": str(e)}
                return self._json(data)
            return self._json({"error": "unknown"}, 404)

        def do_POST(self):
            if not self._allowed():
                return self._json({"error": "not allowed"}, 403)
            n = int(self.headers.get("Content-Length") or 0)
            if n > MAX_BODY:
                return self._json({"error": "too large"}, 413)
            try:
                body = json.loads(self.rfile.read(n) or b"{}")
            except ValueError:
                return self._json({"error": "bad request"}, 400)
            path = urlparse(self.path).path
            if path == "/api/pick":
                title = "Choose the folder to import" if body.get("what") == "source" else "Choose the vault folder"
                if dialog_problem():
                    return self._json({"error": dialog_problem()}, 501)
                return self._json({"path": pick_folder(title, body.get("start", ""))})
            if path == "/api/import":
                src, dst = str(body.get("source", "")).strip(), str(body.get("vault", "")).strip()
                if not os.path.isdir(src):
                    return self._json({"error": "The folder to import doesn't exist."}, 400)
                if not dst:
                    return self._json({"error": "Choose a vault folder."}, 400)
                a, b = os.path.abspath(src), os.path.abspath(dst)
                if a == b or os.path.commonpath([a, b]) == a:
                    return self._json({"error": "The vault must be outside the folder being imported."}, 400)
                if not body.get("confirm"):
                    why = vault.check_source(src, dst)
                    if why:
                        return self._json({"error": "Check the folder first.", "confirm": why}, 409)
                save_settings({"source": src, "vault": dst})
                try:
                    job.start(src, dst, bool(body.get("originals", True)), bool(body.get("git", True)),
                              bool(body.get("subassemblies", True)), bool(body.get("other", True)))
                except ValueError as e:
                    return self._json({"error": str(e)}, 409)
                return self._json({"started": True})
            if path == "/api/open":
                target = str(body.get("vault", ""))
                item = str(body.get("item", ""))
                index = os.path.join(target, vault.INDEX)
                if not os.path.isfile(index):
                    return self._json({"error": "No vault there."}, 404)
                with open(index, encoding="utf-8") as fh:
                    known = json.load(fh).get("items", {})
                if item not in known:  # only designs the vault lists: never an arbitrary path
                    return self._json({"error": "Not in this vault."}, 404)
                rev = str(body.get("revision", ""))
                try:
                    if rev:
                        folder = os.path.join(tempfile.gettempdir(), "sw2sc-releases",
                                              "".join(c if c.isalnum() or c in "-_." else "_" for c in f"{item}-{rev}"))
                        shutil.rmtree(folder, ignore_errors=True)
                        workflow.get_release(target, item, rev, folder)
                        design = os.path.join(folder, *item.split("/"))
                    else:
                        design = os.path.join(target, *item.split("/"))
                    if not os.path.isfile(design):
                        return self._json({"error": "The design file is missing."}, 404)
                    open_in_solidcraft(design)
                except (workflow.WorkflowError, OSError) as e:
                    return self._json({"error": str(e)}, 409)
                return self._json({"ok": True})
            if path in ("/api/workflow", "/api/get-release", "/api/plan", "/api/workflow-tree", "/api/roles"):
                if job.state(0)["running"]:
                    return self._json({"error": "Wait for the import to finish."}, 409)
                target = str(body.get("vault", ""))
                if not os.path.isfile(os.path.join(target, vault.INDEX)):
                    return self._json({"error": "No vault there."}, 404)
                try:
                    me = roles.identity()  # who is acting comes from the login, never from the page
                    if path == "/api/roles":
                        try:
                            on = bool(body.get("value"))
                            roles.edit(target, me, str(body.get("op", "")), str(body.get("who", "")), on)
                        except roles.RolesError as e:
                            return self._json({"error": str(e)}, 409)
                        return self._json({"ok": True})
                    if path == "/api/plan":
                        return self._json(workflow.plan_tree(target, str(body.get("item", "")), str(body.get("action", "")), me))
                    if path == "/api/workflow-tree":
                        plan = workflow.change_tree(target, str(body.get("item", "")), str(body.get("action", "")),
                                                    me, str(body.get("comment", "")))
                        return self._json({"ok": True, "changed": len(plan["steps"])})
                    if path == "/api/workflow":
                        w = workflow.change(target, str(body.get("item", "")), str(body.get("action", "")),
                                            me, str(body.get("comment", "")))
                        return self._json({"ok": True, "state": w["state"], "revision": w["revision"]})
                    if dialog_problem():
                        return self._json({"error": "No folder dialog was found. Install zenity or kdialog."}, 501)
                    dest = pick_folder("Choose where to put this release")
                    if not dest:
                        return self._json({"cancelled": True})
                    files = workflow.get_release(target, str(body.get("item", "")), str(body.get("revision", "")), dest)
                    return self._json({"ok": True, "files": len(files), "to": dest})
                except workflow.WorkflowError as e:
                    return self._json({"error": str(e)}, 409)
            if path == "/api/folders":
                if job.state(0)["running"]:
                    return self._json({"error": "Wait for the import to finish."}, 409)
                target = str(body.get("vault", ""))
                if not os.path.isfile(os.path.join(target, vault.INDEX)):
                    return self._json({"error": "No vault there."}, 404)
                me, op = roles.identity(), str(body.get("op", ""))
                try:
                    if op == "create":
                        return self._json({"ok": True, "folder": folders.create(target, me, str(body.get("name", "")))})
                    if op == "rename":
                        return self._json({"ok": True, "folder": folders.rename(target, me, str(body.get("folder", "")),
                                                                                str(body.get("name", "")))})
                    if op == "remove":
                        return self._json({"ok": True, "moved": folders.remove(target, me, str(body.get("folder", "")))})
                    if op == "move":
                        designs = body.get("items")
                        if not isinstance(designs, list) or len(designs) > 5000:
                            return self._json({"error": "bad request"}, 400)
                        n = folders.move(target, me, [str(d) for d in designs], str(body.get("folder", "")))
                        return self._json({"ok": True, "moved": n})
                except folders.FolderError as e:
                    return self._json({"error": str(e)}, 409)
                return self._json({"error": "unknown"}, 404)
            if path == "/api/show":
                target = str(body.get("path", ""))
                if show_in_file_manager(target):
                    return self._json({"ok": True})
                return self._json({"error": "not found"}, 404)
            return self._json({"error": "unknown"}, 404)
    return Handler


def _history(path: str) -> list[dict]:
    if not os.path.isdir(os.path.join(path, ".git")):
        return []
    try:
        r = subprocess.run(["git", "-C", path, "log", "-20", "--format=%h%x09%ad%x09%s", "--date=format:%Y-%m-%d %H:%M"],
                           capture_output=True, timeout=20)
    except (OSError, subprocess.TimeoutExpired):
        return []
    out = []
    for line in r.stdout.decode("utf-8", "replace").splitlines():
        parts = line.split("\t", 2)
        if len(parts) == 3:
            out.append({"commit": parts[0], "date": parts[1], "message": parts[2]})
    return out


def serve(port: int = 0, open_browser: bool = True) -> None:
    token = secrets.token_urlsafe(24)
    job = Job()
    ThreadingHTTPServer.allow_reuse_address = False  # on Windows reuse lets two servers share a port
    httpd = ThreadingHTTPServer(("127.0.0.1", port), make_handler(token, job))
    url = f"http://127.0.0.1:{httpd.server_address[1]}/?t={token}"
    print(f"sw2sc {__version__} vault window: {url}")
    print("Keep this window open while you use it; press Ctrl+C to stop.")
    sys.stdout.flush()
    if open_browser:
        webbrowser.open(url)
    try:
        httpd.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        httpd.server_close()
