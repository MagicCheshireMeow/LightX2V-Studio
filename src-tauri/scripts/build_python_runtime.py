# -*- coding: utf-8 -*-
"""构建内嵌的精简便携 Python 3.12.16 运行时（方案 A，tar.xz）。

用法（在项目根目录执行）：
    python src-tauri/scripts/build_python_runtime.py
    python src-tauri/scripts/build_python_runtime.py --source D:\\path\\cpython-3.12.16-install_only_stripped.tar.gz
    python src-tauri/scripts/build_python_runtime.py --check   # 只校验已生成产物与清单

产物：
    src-tauri/resources/python312-runtime.tar.xz   （Rust include_bytes! 内嵌进 exe）
    src-tauri/resources/python312-runtime.json     （来源 / 哈希 / 裁剪清单 / 体积记录）

来源：python-build-standalone 20261215 cpython-3.12.16+20261215 x86_64-pc-windows-msvc
      install_only_stripped.tar.gz（22,404,750 字节，SHA-256 见 SOURCE_SHA256）。

方案 A 裁剪（保留 pip / ensurepip / venv / sqlite3 / ssl）：
  - 删除全部 __pycache__（避免重复 9 MiB 字节码）
  - 删除 tcl/、Lib/tkinter、Lib/idlelib、Lib/turtledemo、Lib/turtle.py、DLLs/tcl86t.dll、
    DLLs/tk86t.dll、DLLs/_tkinter.pyd（GUI 运行时用不到）
  - 删除 include/、libs/、pythonw.exe、Lib/pydoc_data、Lib/pydoc.py、Lib/lib2to3
  - 删除测试扩展 DLL（_testcapi / _testclinic / _testbuffer / _testimportmultiple /
    _testmultiphase / _testsinglephase / _ctypes_test / _xxsubinterpreters /
    _xxinterpchannels）

打包使用固定 mtime / uid / gid / 排序的 GNU tar + xz preset 9，保证可复现。
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.request

VERSION = "3.12.16"
RELEASE_DATE = "20261215"
SOURCE_NAME = "cpython-3.12.16+20261215-x86_64-pc-windows-msvc-install_only_stripped.tar.gz"
SOURCE_URL = "https://registry.npmmirror.com/-/binary/python-build-standalone/20261215/" + SOURCE_NAME
SOURCE_FALLBACK_URL = (
    "https://github.com/astral-sh/python-build-standalone/releases/download/20261215/"
    "cpython-3.12.16%2B20261215-x86_64-pc-windows-msvc-install_only_stripped.tar.gz"
)
SOURCE_SHA256 = "51CE1061F62891598A63D3ADEFD55D4E6381AC82F2D2DBC7FE352511789831DA"
SOURCE_BYTES = 22404750
TRIM_POLICY = "A-v1"
ARCHIVE_STEM = "python312-runtime"

# 相对 python/ 的删除项（文件或目录，目录递归删除）
REMOVE_REL_DIRS = [
    "tcl",
    "Lib/tkinter",
    "Lib/idlelib",
    "Lib/turtledemo",
    "Lib/pydoc_data",
    "Lib/lib2to3",
    "include",
    "libs",
]
REMOVE_REL_FILES = [
    "pythonw.exe",
    "Lib/turtle.py",
    "Lib/pydoc.py",
    "DLLs/tcl86t.dll",
    "DLLs/tk86t.dll",
    "DLLs/_tkinter.pyd",
    "DLLs/_testcapi.pyd",
    "DLLs/_testclinic.pyd",
    "DLLs/_testbuffer.pyd",
    "DLLs/_testimportmultiple.pyd",
    "DLLs/_testmultiphase.pyd",
    "DLLs/_testsinglephase.pyd",
    "DLLs/_ctypes_test.pyd",
    "DLLs/_xxsubinterpreters.pyd",
    "DLLs/_xxinterpchannels.pyd",
]
REQUIRED_FILES = [
    "python.exe",
    "python312.dll",
    "DLLs/_ssl.pyd",
    "DLLs/libssl-3-x64.dll",
    "DLLs/libcrypto-3-x64.dll",
    "DLLs/sqlite3.dll",
    "DLLs/_sqlite3.pyd",
    "DLLs/_ctypes.pyd",
    "DLLs/_lzma.pyd",
    "DLLs/_bz2.pyd",
    "Lib/venv/__init__.py",
    "Lib/ensurepip/__init__.py",
    "Lib/site-packages/pip/__init__.py",
]


def sha256_file(path: pathlib.Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest().upper()


def dir_stats(root: pathlib.Path) -> tuple[int, int]:
    files = 0
    total = 0
    for p in root.rglob("*"):
        if p.is_file():
            files += 1
            total += p.stat().st_size
    return files, total


def download(url: str, dest: pathlib.Path) -> None:
    dest.parent.mkdir(parents=True, exist_ok=True)
    tmp = dest.with_suffix(dest.suffix + ".part")
    print(f"downloading {url}")
    req = urllib.request.Request(url, headers={"User-Agent": "LightX2V-Studio-runtime-builder/2.7.0"})
    with urllib.request.urlopen(req, timeout=60) as resp, tmp.open("wb") as out:
        total = int(resp.headers.get("Content-Length") or 0)
        done = 0
        last = time.time()
        while True:
            chunk = resp.read(1024 * 256)
            if not chunk:
                break
            out.write(chunk)
            done += len(chunk)
            if time.time() - last > 2:
                pct = f" {done * 100 / total:.0f}%" if total else ""
                print(f"  {done / 1048576:.1f} MiB{pct}")
                last = time.time()
    tmp.replace(dest)


def ensure_source(args: argparse.Namespace, cache_dir: pathlib.Path) -> pathlib.Path:
    if args.source:
        src = pathlib.Path(args.source).resolve()
        if not src.is_file():
            raise SystemExit(f"源压缩包不存在：{src}")
    else:
        src = cache_dir / SOURCE_NAME
        if not src.is_file() or src.stat().st_size != SOURCE_BYTES:
            try:
                download(args.source_url, src)
            except Exception as exc:
                print(f"主源下载失败（{exc}），尝试 GitHub 备用源…")
                download(SOURCE_FALLBACK_URL, src)
    got = sha256_file(src)
    if got != SOURCE_SHA256:
        raise SystemExit(f"源压缩包 SHA-256 不匹配：{got}（期望 {SOURCE_SHA256}）")
    if src.stat().st_size != SOURCE_BYTES:
        raise SystemExit(f"源压缩包大小不匹配：{src.stat().st_size}（期望 {SOURCE_BYTES}）")
    return src


def trim_tree(py_root: pathlib.Path) -> None:
    removed = 0
    for d in REMOVE_REL_DIRS:
        p = py_root / d
        if p.is_dir():
            shutil.rmtree(p)
            removed += 1
    for f in REMOVE_REL_FILES:
        p = py_root / f
        if p.is_file():
            p.unlink()
            removed += 1
    # 删除所有 __pycache__（含 Lib / site-packages / DLLs 下的）
    for d in sorted(py_root.rglob("__pycache__"), key=lambda x: len(x.parts), reverse=True):
        if d.is_dir():
            shutil.rmtree(d)
            removed += 1
    print(f"trimmed {removed} items ({TRIM_POLICY})")


def validate_trimmed(py_root: pathlib.Path) -> None:
    for rel in REQUIRED_FILES:
        if not (py_root / rel).is_file():
            raise SystemExit(f"裁剪后缺少必需文件：{rel}")
    for rel in REMOVE_REL_DIRS:
        if (py_root / rel).exists():
            raise SystemExit(f"裁剪后仍残留目录：{rel}")
    for rel in REMOVE_REL_FILES:
        if (py_root / rel).exists():
            raise SystemExit(f"裁剪后仍残留文件：{rel}")
    if any(py_root.rglob("__pycache__")):
        raise SystemExit("裁剪后仍残留 __pycache__")


def smoke_test(py_root: pathlib.Path) -> None:
    py = py_root / "python.exe"
    env = os.environ.copy()
    env["PYTHONDONTWRITEBYTECODE"] = "1"
    env["PYTHONIOENCODING"] = "utf-8"
    env["PYTHONUTF8"] = "1"
    checks = [
        ("version", ["-c", "import sys;print(sys.version.split()[0])"]),
        (
            "imports",
            [
                "-c",
                "import ssl, sqlite3, ctypes, zlib, lzma, bz2, json, hashlib, urllib.request, "
                "multiprocessing, concurrent.futures, asyncio, email, http.client, unicodedata, venv, ensurepip; "
                "print('imports-ok')",
            ],
        ),
        ("pip", ["-m", "pip", "--version"]),
    ]
    for name, argv in checks:
        proc = subprocess.run([str(py), *argv], env=env, capture_output=True, text=True, timeout=120)
        if proc.returncode != 0:
            raise SystemExit(f"裁剪运行时自检失败（{name}，退出码 {proc.returncode}）：\n{proc.stdout}\n{proc.stderr}")
        out = proc.stdout.strip().splitlines()
        print(f"smoke {name}: {out[-1] if out else '(ok)'}")
        if name == "version" and (not out or out[-1].strip() != VERSION):
            raise SystemExit(f"运行时版本不符：{out!r}（期望 {VERSION}）")
    if any(py_root.rglob("__pycache__")):
        raise SystemExit("自检后运行时内出现 __pycache__（PYTHONDONTWRITEBYTECODE=1 未生效）")


def pack_xz(py_root: pathlib.Path, out_path: pathlib.Path) -> None:
    """按排序 + 固定元数据把 python/ 目录打成 tar.xz（GNU tar 格式，便于 bsdtar 解压）。"""
    out_path.parent.mkdir(parents=True, exist_ok=True)
    tmp = out_path.with_suffix(out_path.suffix + ".tmp")
    if tmp.exists():
        tmp.unlink()
    entries: list[pathlib.Path] = [py_root]
    entries.extend(sorted(py_root.rglob("*"), key=lambda p: p.relative_to(py_root).as_posix()))
    with tarfile.open(tmp, mode="w:xz", format=tarfile.GNU_FORMAT, preset=9) as tf:
        for path in entries:
            rel = path.relative_to(py_root).as_posix()
            arcname = "python" if rel == "." else f"python/{rel}"
            ti = tarfile.TarInfo(name=arcname)
            ti.mtime = 0
            ti.uid = 0
            ti.gid = 0
            ti.uname = ""
            ti.gname = ""
            st = path.stat()
            if path.is_dir():
                ti.type = tarfile.DIRTYPE
                ti.mode = 0o755
                ti.size = 0
                tf.addfile(ti)
            elif path.is_file():
                ti.type = tarfile.REGTYPE
                ti.mode = 0o755 if path.suffix.lower() in (".exe", ".dll", ".pyd") or path.name.endswith(".exe") else 0o644
                ti.size = st.st_size
                with path.open("rb") as fh:
                    tf.addfile(ti, fh)
            else:
                raise SystemExit(f"不支持的条目类型：{path}")
    tmp.replace(out_path)


def make_manifest(src: pathlib.Path, archive: pathlib.Path, py_root: pathlib.Path, unpacked_files: int, unpacked_bytes: int) -> dict:
    return {
        "version": VERSION,
        "releaseDate": RELEASE_DATE,
        "platform": "windows-x86_64",
        "trimPolicy": TRIM_POLICY,
        "sourceName": SOURCE_NAME,
        "sourceUrl": SOURCE_URL,
        "sourceSha256": SOURCE_SHA256,
        "sourceBytes": SOURCE_BYTES,
        "archive": archive.name,
        "archiveFormat": "tar.xz (xz preset 9, GNU tar, fixed mtime/uid/gid)",
        "archiveSha256": sha256_file(archive),
        "archiveBytes": archive.stat().st_size,
        "uncompressedBytes": unpacked_bytes,
        "fileCount": unpacked_files,
        "removedDirs": REMOVE_REL_DIRS,
        "removedFiles": REMOVE_REL_FILES,
        "removeAllPycache": True,
        "kept": ["pip", "ensurepip", "venv", "sqlite3", "ssl/OpenSSL", "ctypes", "lzma", "bz2"],
        "embeddedTag": f"embedded-python-{VERSION}-trim{TRIM_POLICY}",
    }


def main() -> None:
    root = pathlib.Path(__file__).resolve().parents[2]
    default_out = root / "src-tauri" / "resources" / f"{ARCHIVE_STEM}.tar.xz"
    default_manifest = root / "src-tauri" / "resources" / f"{ARCHIVE_STEM}.json"
    ap = argparse.ArgumentParser(description="Build embedded trimmed portable Python 3.12.16 (scheme A, tar.xz)")
    ap.add_argument("--source", default="", help="local source tar.gz (skips download)")
    ap.add_argument("--source-url", default=SOURCE_URL, help="primary download URL")
    ap.add_argument("--cache-dir", default=str(pathlib.Path(tempfile.gettempdir()) / "lx2v-python-runtime-cache"))
    ap.add_argument("--out", default=str(default_out))
    ap.add_argument("--manifest", default=str(default_manifest))
    ap.add_argument("--keep-work", action="store_true")
    ap.add_argument("--check", action="store_true", help="only verify existing output/manifest")
    args = ap.parse_args()

    out = pathlib.Path(args.out)
    manifest_path = pathlib.Path(args.manifest)
    if args.check:
        if not out.is_file() or not manifest_path.is_file():
            raise SystemExit("产物或清单不存在，请先运行构建脚本")
        m = json.loads(manifest_path.read_text(encoding="utf-8"))
        got = sha256_file(out)
        if got != m.get("archiveSha256") or out.stat().st_size != m.get("archiveBytes"):
            raise SystemExit(f"产物与清单不一致：sha={got} bytes={out.stat().st_size}")
        print(f"OK {out} sha256={got} bytes={out.stat().st_size}")
        return

    src = ensure_source(args, pathlib.Path(args.cache_dir))
    print(f"source OK: {src} sha256={SOURCE_SHA256} bytes={SOURCE_BYTES}")
    work = pathlib.Path(tempfile.mkdtemp(prefix="lx2v-pytrim-"))
    try:
        with tarfile.open(src, mode="r:gz") as tf:
            if sys.version_info >= (3, 12):
                tf.extractall(work, filter="data")
            else:
                tf.extractall(work)
        py_root = work / "python"
        if not (py_root / "python.exe").is_file():
            raise SystemExit("源压缩包内未找到 python/python.exe")
        trim_tree(py_root)
        validate_trimmed(py_root)
        smoke_test(py_root)
        validate_trimmed(py_root)
        files, total = dir_stats(py_root)
        pack_xz(py_root, out)
        manifest = make_manifest(src, out, py_root, files, total)
        manifest_path.parent.mkdir(parents=True, exist_ok=True)
        manifest_path.write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        print(
            f"built {out.name}: {out.stat().st_size} bytes ({out.stat().st_size / 1048576:.2f} MiB), "
            f"unpacked {total} bytes ({total / 1048576:.2f} MiB), files={files}, sha256={manifest['archiveSha256']}"
        )
        print(f"manifest: {manifest_path}")
    finally:
        if not args.keep_work:
            shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()