#!/usr/bin/env python3
"""Arma el zip instalable de una plataforma y, con --publicar, deja release/ listo para subir.

    python3 empaquetar.py linux-x64 core/target/release/libmiauyogurt_core.so
    python3 empaquetar.py windows-x64 core/target/x86_64-pc-windows-gnu/release/miauyogurt_core.dll
    python3 empaquetar.py --publicar        (con los dos zip ya hechos en dist/)

release/manifest.json es lo que lee el actualizador del addon: versión, tamaño y SHA-256."""
import hashlib
import json
import re
import shutil
import sys
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent
LIBS = {"linux-x64": ("miauyogurt_core.so", b"\x7fELF"), "windows-x64": ("miauyogurt_core.pyd", b"MZ")}
toml = (ROOT / "addon/blender_manifest.toml").read_text(encoding="utf-8")
VER = re.search(r'^version = "(\d+\.\d+\.\d+)"', toml, re.M).group(1)


def empaquetar(plat, binario):
    crate = re.search(r'^version = "(.*)"', (ROOT / "core/Cargo.toml").read_text(encoding="utf-8"), re.M).group(1)
    if crate != VER:
        sys.exit(f"La versión no coincide: Cargo.toml {crate}, blender_manifest.toml {VER}")
    nombre, magia = LIBS[plat]
    lib = Path(binario).read_bytes()
    if not lib.startswith(magia):
        sys.exit(f"{binario} no es un módulo de {plat}")
    out = ROOT / "dist" / f"miauyogurt-{VER}-{plat}.zip"
    out.parent.mkdir(exist_ok=True)
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        for f in sorted((ROOT / "addon").glob("*.py")):
            z.write(f, f.name)
        z.writestr("blender_manifest.toml", toml.replace("PLATFORM", plat))
        z.writestr(nombre, lib)
    print("listo:", out)


def publicar():
    rel = ROOT / "release"
    rel.mkdir(exist_ok=True)
    files = {}
    for plat in LIBS:
        src = ROOT / "dist" / f"miauyogurt-{VER}-{plat}.zip"
        if not src.exists():
            sys.exit(f"Falta {src.name}: compila las dos plataformas antes de publicar")
        dst = rel / f"miauyogurt-{plat}.zip"
        shutil.copyfile(src, dst)
        b = dst.read_bytes()
        files[dst.name] = {"size": len(b), "sha256": hashlib.sha256(b).hexdigest()}
    (rel / "manifest.json").write_text(json.dumps({"version": VER, "files": files}, indent=2) + "\n", encoding="utf-8")
    (rel / "version.txt").write_text(VER + "\n", encoding="utf-8")
    print(f"release/ listo con la {VER}. Súbelo todo en un mismo commit.")


if __name__ == "__main__":
    if sys.argv[1:] == ["--publicar"]:
        publicar()
    elif len(sys.argv) == 3 and sys.argv[1] in LIBS:
        empaquetar(*sys.argv[1:])
    else:
        sys.exit(__doc__)
