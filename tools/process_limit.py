"""Run a subprocess with a watchdog memory ceiling and timeout."""
from __future__ import annotations

import ctypes
import os
import subprocess
import time
from ctypes import wintypes


if os.name == "nt":
    psapi = ctypes.WinDLL("psapi", use_last_error=True)
    psapi.GetProcessMemoryInfo.argtypes = [wintypes.HANDLE, ctypes.c_void_p, wintypes.DWORD]
    psapi.GetProcessMemoryInfo.restype = wintypes.BOOL
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.CreateToolhelp32Snapshot.argtypes = [wintypes.DWORD, wintypes.DWORD]
    kernel32.CreateToolhelp32Snapshot.restype = wintypes.HANDLE
    kernel32.Process32First.argtypes = kernel32.Process32Next.argtypes = [wintypes.HANDLE, ctypes.c_void_p]
    kernel32.Process32First.restype = kernel32.Process32Next.restype = wintypes.BOOL
    kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    kernel32.OpenProcess.restype = wintypes.HANDLE
    kernel32.CloseHandle.argtypes = [wintypes.HANDLE]


    class ProcessEntry(ctypes.Structure):
        _fields_ = [("dwSize", wintypes.DWORD), ("cntUsage", wintypes.DWORD), ("th32ProcessID", wintypes.DWORD),
                    ("th32DefaultHeapID", ctypes.c_size_t), ("th32ModuleID", wintypes.DWORD),
                    ("cntThreads", wintypes.DWORD), ("th32ParentProcessID", wintypes.DWORD),
                    ("pcPriClassBase", wintypes.LONG), ("dwFlags", wintypes.DWORD), ("szExeFile", ctypes.c_char * 260)]


    class ProcessMemoryCounters(ctypes.Structure):
        _fields_ = [("cb", wintypes.DWORD), ("PageFaultCount", wintypes.DWORD),
                    ("PeakWorkingSetSize", ctypes.c_size_t), ("WorkingSetSize", ctypes.c_size_t),
                    ("QuotaPeakPagedPoolUsage", ctypes.c_size_t), ("QuotaPagedPoolUsage", ctypes.c_size_t),
                    ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t), ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
                    ("PagefileUsage", ctypes.c_size_t), ("PeakPagefileUsage", ctypes.c_size_t)]


def descendants(pid: int) -> set:
    """The ids of the processes a process started, and those they started."""
    started: dict = {}
    snapshot = kernel32.CreateToolhelp32Snapshot(2, 0)      # (TH32CS_SNAPPROCESS)
    if snapshot == ctypes.c_void_p(-1).value:
        return set()
    try:
        entry = ProcessEntry()
        entry.dwSize = ctypes.sizeof(entry)
        more = kernel32.Process32First(snapshot, ctypes.byref(entry))
        while more:
            started.setdefault(entry.th32ParentProcessID, []).append(entry.th32ProcessID)
            more = kernel32.Process32Next(snapshot, ctypes.byref(entry))
    finally:
        kernel32.CloseHandle(snapshot)
    found, left = set(), [pid]
    while left:
        for child in started.get(left.pop(), ()):
            if child != pid and child not in found:
                found.add(child)
                left.append(child)
    return found


def _working_set(handle) -> int:
    counters = ProcessMemoryCounters()
    counters.cb = ctypes.sizeof(counters)
    if not psapi.GetProcessMemoryInfo(handle, ctypes.byref(counters), counters.cb):
        raise OSError(ctypes.get_last_error(), "GetProcessMemoryInfo failed")
    return counters.WorkingSetSize


def working_set(process) -> int:
    """The memory of the process and of those it started. A virtual environment's python.exe, for
    one, only starts the real interpreter, and solidcraft-cli starts SolidCraft."""
    total = _working_set(process._handle)
    for pid in descendants(process.pid):
        handle = kernel32.OpenProcess(0x1000, False, pid)       # (PROCESS_QUERY_LIMITED_INFORMATION)
        if handle:
            try:
                total += _working_set(handle)
            except OSError:
                pass        # (it ended meanwhile)
            finally:
                kernel32.CloseHandle(handle)
    return total


def kill_tree(process):
    subprocess.run(["taskkill", "/F", "/T", "/PID", str(process.pid)],
                   capture_output=True, timeout=10)


def run(args, timeout: int, memory_mb: int = 8192) -> subprocess.CompletedProcess:
    if os.name != "nt":
        return subprocess.run(args, capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=timeout)
    process = subprocess.Popen(args, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                               encoding="utf-8", errors="replace")
    started = time.monotonic()
    limited = False
    try:
        while process.poll() is None:
            if working_set(process) > memory_mb * 1024 * 1024:
                limited = True
                kill_tree(process)
                break
            if time.monotonic() - started > timeout:
                kill_tree(process)
                stdout, stderr = process.communicate()
                stderr = (stderr or "") + f"\ntimeout {timeout}s"
                return subprocess.CompletedProcess(args, -9, stdout, stderr)
            try:
                stdout, stderr = process.communicate(timeout=0.25)
                if limited:
                    stderr = (stderr or "") + f"\nmemory limit {memory_mb} MiB exceeded"
                return subprocess.CompletedProcess(args, process.returncode, stdout, stderr)
            except subprocess.TimeoutExpired:
                pass
        stdout, stderr = process.communicate()
        if limited:
            stderr = (stderr or "") + f"\nmemory limit {memory_mb} MiB exceeded"
        return subprocess.CompletedProcess(args, -9 if limited else process.returncode, stdout, stderr)
    finally:
        if process.poll() is None:
            kill_tree(process)
