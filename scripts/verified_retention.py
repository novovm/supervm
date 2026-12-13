"""Retire only unchanged, individually registered build outputs after validation."""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import zipfile


def digest(path):
    with path.open("rb") as stream:
        h = hashlib.sha256()
        for data in iter(lambda: stream.read(1024 * 1024), b""):
            h.update(data)
        return h.hexdigest()


def plain(path):
    return all(not p.is_symlink() and not getattr(p.lstat(), "st_file_attributes", 0) & 1024
               for p in (path, *path.parents))


def busy(root):
    if os.name == "nt":
        import ctypes
        from ctypes import wintypes
        open_file = ctypes.windll.kernel32.CreateFileW
        open_file.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, ctypes.c_void_p,
                              wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE]
        open_file.restype = wintypes.HANDLE
        for p in ([root] if root.is_file() else root.rglob("*")):
            if p.is_file():
                handle = open_file(str(p), 0x80000000, 0, None, 3, 0, None)
                if handle in (None, wintypes.HANDLE(-1).value):
                    return True
                ctypes.windll.kernel32.CloseHandle(wintypes.HANDLE(handle))
        script = """$ErrorActionPreference='Stop'
$p=$env:RETIRE_PACKAGE_PATH
foreach($v in @(Get-CimInstance Win32_Process | Where-Object ProcessId -ne $PID)){
 if(("$($v.ExecutablePath) $($v.CommandLine)").IndexOf($p,[StringComparison]::OrdinalIgnoreCase) -ge 0){exit 1}
}
foreach($v in Get-CimInstance Win32_Service){
 if(([string]$v.PathName).IndexOf($p,[StringComparison]::OrdinalIgnoreCase) -ge 0){exit 1}
}
exit 0"""
        return subprocess.run(["powershell.exe", "-NoProfile", "-Command", script],
                              env=dict(os.environ, RETIRE_PACKAGE_PATH=str(root))).returncode != 0
    if str(root).startswith("/mnt/"):
        return True  # cannot inspect Windows handles from WSL
    check = subprocess.run(["lsof", "-nP", *([] if root.is_file() else ["+D"]), str(root)], capture_output=True)
    return check.returncode != 1 or bool(check.stderr or check.stdout)


def inventory(folder, names=None):
    if not plain(folder):
        raise ValueError("redirected output")
    rows = {}
    for path in (folder.rglob("*") if names is None else (folder / n for n in names)):
        if not plain(path) or not path.is_relative_to(folder) or ".." in path.parts:
            raise ValueError("unsafe path")
        if path.is_dir():
            continue
        if not path.is_file() or path.stat().st_nlink != 1:
            raise ValueError("not an independent file")
        rel = path.relative_to(folder).as_posix()
        if re.search(r"(?i)(evidence|diagnostic|crash|\.log$|\.dmp$|\.sqlite|\.db$|\.etl$|\.jsonl$|\.pdb$|\.keep$)", rel):
            continue
        if (names is not None and not path.suffix) or path.suffix.lower() in {".dll", ".so", ".dylib", ".a", ".lib", ".aar", ".zip", ".exe", ".vsix"}:
            rows[rel] = digest(path)
    return rows


def register(folder, purpose, names=None, zip_prefix=None):
    folder = Path(folder).absolute()
    if folder.name in ('.','..') or not plain(folder) or not re.fullmatch(r"[\w.-]+", folder.name):
        return
    rows = inventory(folder, names)
    if not rows or any((folder / n).stat().st_size == 0 for n in rows):
        return
    # Records live outside the signed or checksummed package.
    ledger = folder.parent / ".verified-builds"
    ledger.mkdir(exist_ok=True)
    if not plain(ledger):
        return
    key = hashlib.sha256(json.dumps([purpose, sorted(rows)], sort_keys=True).encode()).hexdigest()
    marker = ledger / (key + "-" + folder.name + ".json")
    # Rechecking a historical package must never promote it above a newer build.
    record = dict(folder=folder.name, key=key, files=rows)
    if zip_prefix:
        if not re.fullmatch(r"aoem-[\w.-]+-", zip_prefix):
            return
        archive = folder.parent / (zip_prefix + folder.name + ".zip")
        if not plain(archive) or archive.stat().st_nlink != 1:
            return
        with zipfile.ZipFile(archive) as z:
            members = {n.replace("\\", "/"): n for n in z.namelist()}
            if z.testzip() or any(hashlib.sha256(z.read(members[n])).hexdigest() != h for n,h in rows.items()):
                return
        record["zip"] = digest(archive)
    refresh = not marker.exists()
    if not refresh:
        if not plain(marker) or marker.stat().st_nlink != 1:
            return
        if json.loads(marker.read_text()) != record:
            # A validated rebuild in a fixed destination can replace its own receipt.
            if max((folder / n).stat().st_mtime_ns for n in rows) <= marker.stat().st_mtime_ns:
                return
            refresh = True
    if refresh:
        with tempfile.NamedTemporaryFile("w", dir=ledger, delete=False) as tmp:
            json.dump(record, tmp)
        os.replace(tmp.name, marker)
    for prior in ledger.glob(key + "-*.json"):
        if prior == marker or not plain(prior) or prior.stat().st_mtime_ns >= marker.stat().st_mtime_ns:
            continue
        data = json.loads(prior.read_text())
        name = data["folder"]
        if not re.fullmatch(r"[\w.-]+", name) or name in (".", "..") or prior.name != key + "-" + name + ".json":
            continue
        old = folder.parent / name
        if old == folder or not old.is_dir() or not plain(old) or data["key"] != key:
            continue
        if set(data["files"]) != set(rows) or not all((old / n).is_file() for n in rows):
            continue
        def generation(directory):
            for filename in ("release-manifest.json", "manifest.json", "SHA256SUMS"):
                manifest = directory / filename
                if names is None or purpose[0] == "signed":
                    if manifest.is_file():
                        return manifest.stat().st_mtime_ns
            return max((directory / n).stat().st_mtime_ns for n in rows)
        if generation(old) >= generation(folder):
            continue
        if any(not plain(p) or re.search(r'(?i)(diagnostic|evidence|crash|[.]keep$)', p.name) or p.suffix.lower() in {'.dmp','.sqlite','.etl','.jsonl','.db'} or p.name.lower() in {'evidence','diagnostics','reports','.keep'} for p in old.rglob('*')):
            continue
        if inventory(old, names) != data["files"] or inventory(folder, names) != rows or busy(old):
            continue
        if zip_prefix:
            previous = old.parent / (zip_prefix + name + ".zip")
            if (not plain(previous) or previous.stat().st_nlink != 1 or busy(previous)
                    or digest(previous) != data.get("zip") or digest(archive) != record["zip"]):
                continue
            previous.unlink()
        for rel in rows:
            path = old / rel
            if plain(path) and digest(path) == data["files"][rel]:
                path.unlink()
        print("Retired verified build payload:", old, file=sys.stderr)


if __name__ == "__main__":
    try:
        mode, directory, *args = sys.argv[1:]
        root = Path(directory).absolute()
        if mode == "signed":
            manifest = root / "release-manifest.json"
            m = json.loads(manifest.read_text(encoding="utf-8-sig"))
            if (digest(manifest) == args[0] and not m.get("client_profile_issuance")
                    and re.fullmatch(r"(windows|linux)-x86_64-[a-f0-9]{7,40}", root.name)):
                paths = [e["path"] for e in m["artifacts"]]
                if all(not Path(n).is_absolute() and ".." not in Path(n).parts
                       and digest(root / n) == e["sha256"] for n, e in zip(paths, m["artifacts"])):
                    register(root, [mode, m["target"], m["scope"]], paths)
        elif mode == "wallet":
            file = root / args[0]
            if file.parent == root and file.suffix == ".zip" and plain(file):
                with zipfile.ZipFile(file) as z:
                    if z.testzip() or hashlib.sha256(z.read("jni/arm64-v8a/libaoem_ffi.so")).hexdigest() != args[1]:
                        raise ValueError("wallet validation failed")
                register(root, [mode, "android-arm64", file.name], [file.name])
        elif mode == "apple":
            product = root / args[0]
            if (product.parent == root and product.suffix == ".xcframework" and plain(product)
                    and (product / "Info.plist").is_file()):
                libs = list(product.glob("*/*.a"))
                if len(libs) == 2 and all(plain(lib) for lib in libs):
                    register(root, [mode, product.name], [lib.relative_to(root).as_posix() for lib in libs])
        elif mode == "aar":
            file = root / args[0]
            if file.parent != root or file.suffix != ".aar" or not plain(file):
                raise ValueError("unsafe AAR")
            with zipfile.ZipFile(file) as z:
                if z.testzip() or "classes.jar" not in z.namelist():
                    raise ValueError("invalid AAR")
            register(root, [mode, file.name], [file.name])
        elif mode == "beta" and re.fullmatch(r"\d{8}-\d{6}", root.name):
            for line in (root / "SHA256SUMS").read_text(encoding="utf-8-sig").splitlines():
                sha, name = line.split("  ", 1)
                if ".." in Path(name).parts or Path(name).is_absolute() or digest(root / name) != sha:
                    raise ValueError("beta package hash mismatch")
            register(root, [mode, *args], zip_prefix="aoem-" + args[-1] + "-" if args[2] == "True" else None)
    except (OSError, ValueError, KeyError, IndexError, TypeError, zipfile.BadZipFile) as error:
        print("Retention deferred:", error, file=sys.stderr)
