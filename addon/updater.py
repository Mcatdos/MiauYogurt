# Actualizador de MiauYogurt (sin bpy: se puede llamar desde otro hilo y probar solo).
# Mismo método que Miautify: todo se lee de un mismo commit de GitHub, se comprueba tamaño,
# SHA-256 y contenido, y los archivos en uso se renombran a .old (Windows no deja pisar un
# .pyd cargado). Si algo falla a medias, queda la versión que había.
# SPDX-License-Identifier: GPL-3.0-or-later

import hashlib
import io
import json
import os
import platform
import re
import socket
import ssl
import subprocess
import sys
import time
import urllib.error
import urllib.request
import zipfile

REPO = "Mcatdos/MiauYogurt"
API = f"https://api.github.com/repos/{REPO}"
RAW = f"https://raw.githubusercontent.com/{REPO}"
ZIPS = {"linux-x64": "miauyogurt-linux-x64.zip", "windows-x64": "miauyogurt-windows-x64.zip"}
LIBS = {"linux-x64": ("miauyogurt_core.so", b"\x7fELF"), "windows-x64": ("miauyogurt_core.pyd", b"MZ")}
MAX_SIZE = 200 * 1024 * 1024
CHUNK = 256 * 1024


class UpdateError(Exception):
    """Mensaje listo para enseñar."""


def parse_version(v):
    m = re.fullmatch(r"v?(\d{1,6})\.(\d{1,6})\.(\d{1,6})", str(v).strip())
    return tuple(int(x) for x in m.groups()) if m else None


def is_newer(remote, local):
    r, l = parse_version(remote), parse_version(local)
    return r is not None and l is not None and r > l


def platform_id():
    if platform.machine().lower() not in {"x86_64", "amd64"}:
        return None
    return {"linux": "linux-x64", "win32": "windows-x64"}.get(sys.platform)


def installed_version(folder):
    try:
        with open(os.path.join(folder, "blender_manifest.toml"), encoding="utf-8") as f:
            return manifest_field(f.read(), "version") or "0.0.0"
    except OSError:
        return "0.0.0"


def manifest_field(text, key):
    m = re.search(rf'^{key}\s*=\s*"([^"]*)"', text, re.M)
    return m.group(1) if m else None


# --------------------------------------------------------------------------
# Red
# --------------------------------------------------------------------------

def _context():
    ctx = ssl.create_default_context()
    try:  # el Python de Blender no siempre encuentra los certificados del sistema
        import certifi
        ctx.load_verify_locations(certifi.where())
    except Exception:
        pass
    return ctx


def _friendly(e):
    if isinstance(e, urllib.error.HTTPError):
        if e.code in {403, 429}:
            return "GitHub puso un límite de consultas por un rato. Prueba más tarde."
        if e.code == 404:
            return "No se encontró la actualización en GitHub."
        return f"GitHub respondió con un error ({e.code}). Prueba más tarde."
    r = getattr(e, "reason", e)
    if isinstance(r, ssl.SSLError):
        return "No se pudo comprobar la conexión segura con GitHub (¿fecha del equipo mal puesta?)."
    if isinstance(r, socket.gaierror):
        return "No hay conexión a internet."
    return "No se pudo conectar con GitHub. Revisa tu conexión."


def _request(url, headers):
    h = {"User-Agent": "MiauYogurt"}
    h.update(headers)
    return urllib.request.urlopen(urllib.request.Request(url, headers=h), timeout=20, context=_context())


def _retry(e):
    return not isinstance(e, urllib.error.HTTPError) or e.code >= 500


def get_small(url, accept=None, limit=1 << 20):
    err = None
    for i in range(3):
        if i:
            time.sleep(1.5 * i)
        try:
            with _request(url, {"Accept": accept} if accept else {}) as r:
                return r.read(limit)
        except (OSError, ValueError) as e:  # URLError y los cortes de conexión son OSError
            err = e
            if not _retry(e):
                break
        except Exception as e:  # http.client: respuesta cortada
            err = e
    raise UpdateError(_friendly(err))


def download(url, size, progress=None, stop=None):
    """Baja `size` bytes; si se corta, sigue donde iba."""
    data = bytearray()
    fails = 0
    while len(data) < size:
        try:
            headers = {"Range": f"bytes={len(data)}-"} if data else {}
            with _request(url, headers) as r:
                if data and r.status != 206:  # no aceptó seguir: desde el principio
                    data.clear()
                while True:
                    if stop is not None and stop():
                        raise UpdateError("Descarga cancelada.")
                    b = r.read(CHUNK)
                    if not b:
                        break
                    data += b
                    fails = 0
                    if len(data) > size:
                        raise UpdateError("La descarga no coincide con lo publicado. Prueba más tarde.")
                    if progress:
                        progress(len(data) / size)
            if len(data) < size:
                raise OSError("respuesta incompleta")
        except UpdateError:
            raise
        except Exception as e:
            fails += 1
            if fails >= 6 or not _retry(e):
                raise UpdateError(_friendly(e)) from None
            time.sleep(min(8.0, 1.0 * fails))
    return bytes(data)


# --------------------------------------------------------------------------
# Qué hay publicado
# --------------------------------------------------------------------------

def parse_release(raw, name):
    """manifest.json -> (versión, tamaño, sha256) de ese zip."""
    try:
        m = json.loads(raw)
        ver, f = m["version"], m["files"][name]
        size, sha = int(f["size"]), str(f["sha256"]).lower()
    except (ValueError, KeyError, TypeError):
        raise UpdateError("La información de la actualización está dañada. Prueba más tarde.") from None
    if parse_version(ver) is None or not 0 < size <= MAX_SIZE or not re.fullmatch(r"[0-9a-f]{64}", sha):
        raise UpdateError("La información de la actualización está dañada. Prueba más tarde.")
    return ver, size, sha


def check(plat):
    """Lo último publicado: (versión, tamaño, sha256, url). Todo del mismo commit, para que
    la versión, la suma y el archivo siempre correspondan."""
    if plat not in ZIPS:
        raise UpdateError("No hay versiones publicadas para este sistema.")
    commit = get_small(f"{API}/commits/main", "application/vnd.github.sha").decode("ascii", "replace").strip()
    if not re.fullmatch(r"[0-9a-f]{40}", commit):
        raise UpdateError("GitHub dio una respuesta que no se entiende. Prueba más tarde.")
    ver, size, sha = parse_release(get_small(f"{RAW}/{commit}/release/manifest.json"), ZIPS[plat])
    return ver, size, sha, f"{RAW}/{commit}/release/{ZIPS[plat]}"


# --------------------------------------------------------------------------
# Comprobar e instalar
# --------------------------------------------------------------------------

def unpack(data, size, sha, version, plat, blender=None):
    """Comprueba el zip y devuelve {nombre: contenido}."""
    if len(data) != size or hashlib.sha256(data).hexdigest() != sha:
        raise UpdateError("La descarga llegó dañada. Prueba otra vez.")
    files = {}
    try:
        with zipfile.ZipFile(io.BytesIO(data)) as z:
            for i in z.infolist():
                # solo archivos sueltos: nada de carpetas ni rutas que salgan de la del addon
                if not re.fullmatch(r"[A-Za-z0-9_][A-Za-z0-9_.\-]*", i.filename) or i.file_size > MAX_SIZE:
                    raise UpdateError("El paquete publicado no es válido.")
                files[i.filename] = z.read(i)
    except (zipfile.BadZipFile, RuntimeError, EOFError):
        raise UpdateError("La descarga llegó dañada. Prueba otra vez.") from None
    lib, magic = LIBS[plat]
    if not {"__init__.py", "blender_manifest.toml", lib} <= set(files) or not files[lib].startswith(magic):
        raise UpdateError("El paquete publicado no es para este sistema.")
    try:
        toml = files["blender_manifest.toml"].decode("utf-8")
        for n, b in files.items():
            if n.endswith(".py"):
                compile(b, n, "exec")
    except (UnicodeDecodeError, SyntaxError, ValueError):
        raise UpdateError("El paquete publicado está dañado.") from None
    if manifest_field(toml, "id") != "miauyogurt" or manifest_field(toml, "version") != version:
        raise UpdateError("El paquete publicado no corresponde a su versión.")
    need = parse_version(manifest_field(toml, "blender_version_min") or "")
    if blender is not None and need is not None and tuple(blender) < need:
        raise UpdateError(f"La versión {version} necesita Blender {'.'.join(map(str, need))} o más nuevo.")
    return files


def check_loads(path, version, python=None):
    """Carga el solver nuevo en un proceso aparte: si no arranca en este equipo, no se instala."""
    exe = python or sys.executable or ""
    if not re.match(r"python", os.path.basename(exe), re.I) or not os.path.isfile(exe):
        return  # Blender sin intérprete aparte: valen la suma y la cabecera
    code = ("import importlib.util as u,sys;s=u.spec_from_file_location('miauyogurt_core',sys.argv[1]);"
            "m=u.module_from_spec(s);s.loader.exec_module(m);print(m.__version__)")
    kw = {"creationflags": 0x08000000} if sys.platform == "win32" else {}  # sin ventana de consola
    try:
        r = subprocess.run([exe, "-I", "-c", code, path], capture_output=True, text=True, timeout=60, **kw)
    except (OSError, subprocess.SubprocessError):
        return
    if r.returncode != 0 or r.stdout.strip() != version:
        raise UpdateError("La versión nueva no arranca en este equipo; se dejó la que tenías.")


def _rename(a, b):
    """os.replace con reintentos: el antivirus de Windows retiene los archivos recién escritos."""
    for i in range(8):
        try:
            os.replace(a, b)
            return
        except PermissionError:
            if i == 7:
                raise
            time.sleep(0.15 * (i + 1))


def _free_old(path):
    for i in range(100):
        p = path + (".old" if i == 0 else f".old{i}")
        if not os.path.lexists(p):
            return p
        try:
            os.remove(p)
            return p
        except OSError:
            continue
    raise UpdateError("Hay demasiados archivos viejos sin borrar: reinicia Blender.")


def prepare(folder, files, version, plat, python=None):
    """Escribe los archivos nuevos junto a los que están en uso (como .new) y prueba el solver."""
    lib = LIBS[plat][0]
    test = os.path.join(folder, "nuevo_" + lib)  # con extensión de módulo, para poder cargarlo
    try:
        for n, b in files.items():
            p = os.path.join(folder, n + ".new")
            with open(p, "wb") as f:
                f.write(b)
                f.flush()
                os.fsync(f.fileno())
        _rename(os.path.join(folder, lib + ".new"), test)
        check_loads(test, version, python)
        _rename(test, os.path.join(folder, lib + ".new"))
    except OSError as e:
        discard(folder, files)
        raise UpdateError(f"No se pudo escribir en la carpeta del addon: {e.strerror or e}") from None
    except UpdateError:
        discard(folder, files)
        raise


def discard(folder, names):
    for n in list(names):
        for p in (n + ".new", "nuevo_" + n):
            try:
                os.remove(os.path.join(folder, p))
            except OSError:
                pass


def swap(folder, names):
    """Pone los .new en su sitio. O entran todos, o queda todo como estaba."""
    done = []  # (destino, copia vieja o None)
    try:
        for n in sorted(names):
            dst = os.path.join(folder, n)
            old = None
            if os.path.lexists(dst):
                old = _free_old(dst)
                _rename(dst, old)
            done.append((dst, old))
            _rename(dst + ".new", dst)
    except (OSError, UpdateError) as e:
        for dst, old in reversed(done):
            try:
                if old is not None:
                    _rename(old, dst)
                elif os.path.lexists(dst):
                    os.remove(dst)
            except OSError:
                pass
        discard(folder, names)
        raise UpdateError(f"No se pudo instalar; se dejó la versión que tenías ({getattr(e, 'strerror', None) or e}).") from None


def clean(folder):
    """Borra lo que dejó una actualización anterior (en Windows, el solver viejo solo se
    puede borrar cuando Blender ya se reinició)."""
    try:
        names = os.listdir(folder)
    except OSError:
        return
    for n in names:
        if re.fullmatch(r".+\.(old\d*|new)", n) or n.startswith("nuevo_miauyogurt_core"):
            try:
                os.remove(os.path.join(folder, n))
            except OSError:
                pass
