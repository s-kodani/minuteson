"""Pinned whisper.cpp source and the macOS build helpers of the resident workers.

`mon_inference_runtime.py` compiles the workers with these CMake options and
checks every built binary here. No app/user data or global tool installation is
touched.
"""
from contextlib import contextmanager
import fcntl
import hashlib
import os
from pathlib import Path
import re
import signal
import stat
import subprocess

REPOSITORY = Path(__file__).resolve().parents[1]
COMMIT = "927cfce34f31707e17f2bff35c349632fb9e2c3a"
VERSION = "v1.9.4"
SOURCE_URL = f"https://codeload.github.com/ggml-org/whisper.cpp/tar.gz/{COMMIT}"
SOURCE_BYTES = 9357755
# Independently calculated from the acquired official archive, not a signature.
SOURCE_SHA = "41b664fee09e79176ac277b5237debec34f8d74af3c7d71f333f1ec67989ecde"
MAX_BINARY = 16 * 1024 ** 2
OPTIONS = (
    "-DCMAKE_BUILD_TYPE=Release", "-DBUILD_SHARED_LIBS=OFF",
    "-DCMAKE_C_COMPILER=/usr/bin/clang", "-DCMAKE_CXX_COMPILER=/usr/bin/clang++",
    "-DCMAKE_OSX_ARCHITECTURES=arm64", "-DCMAKE_OSX_DEPLOYMENT_TARGET=15.0",
    "-DGGML_NATIVE=OFF", "-DGGML_CPU_ARM_ARCH=armv8-a",
    "-DGGML_METAL=ON", "-DGGML_METAL_EMBED_LIBRARY=ON",
    "-DGGML_OPENMP=OFF", "-DGGML_ACCELERATE=ON",
    "-DGGML_BLAS=ON", "-DGGML_BLAS_VENDOR=Apple", "-DGGML_CPU_KLEIDIAI=OFF",
    "-DGGML_BACKEND_DL=OFF", "-DWHISPER_COREML=OFF", "-DWHISPER_OPENVINO=OFF",
    "-DWHISPER_BUILD_TESTS=OFF", "-DWHISPER_BUILD_EXAMPLES=ON",
    "-DFETCHCONTENT_FULLY_DISCONNECTED=ON",
)


def private(path, *, directory=False):
    if not path.is_absolute() or path.resolve() != path or path.is_symlink():
        raise ValueError("runtime path must be absolute and have no linked parents")
    info = path.stat()
    if not (stat.S_ISDIR(info.st_mode) if directory else stat.S_ISREG(info.st_mode)):
        raise ValueError("runtime path has the wrong file type")
    return path


def digest(path):
    private(path)
    hasher = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            hasher.update(block)
    return hasher.hexdigest()


def environment(cmake):
    # Do not carry signing secrets, proxy/TLS overrides, DYLD or caller CFLAGS.
    return {"PATH": f"{cmake.parent}:/usr/bin:/bin:/usr/sbin:/sbin", "LC_ALL": "C"}


def command(argv, *, env=None, timeout=600):
    if env is None:
        env = {"PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "LC_ALL": "C"}
    process = subprocess.Popen(argv, env=env, start_new_session=True,
                               stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                               stderr=subprocess.PIPE)
    try:
        stdout, stderr = process.communicate(timeout=timeout)
    except (subprocess.TimeoutExpired, KeyboardInterrupt):
        try:
            os.killpg(process.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        try:
            process.communicate(timeout=5)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.communicate()
        raise
    if len(stdout) + len(stderr) > 4 * 1024 ** 2:
        raise ValueError("runtime tool output exceeded the diagnostic limit")
    if process.returncode:
        details = stderr.decode("utf8", errors="replace")[-8192:]
        raise ValueError(f"{Path(argv[0]).name} failed (exit {process.returncode}); no runtime published: {details}")
    return stdout, stderr


def verify_binary(binary):
    private(binary)
    if not 0 < binary.stat().st_size <= MAX_BINARY or not binary.stat().st_mode & 0o111:
        raise ValueError("runtime binary size or execute permission is invalid")
    arches, _ = command(["/usr/bin/lipo", "-archs", str(binary)], timeout=30)
    if arches.strip() != b"arm64":
        raise ValueError("runtime must be arm64 only")
    dependencies, _ = command(["/usr/bin/otool", "-L", str(binary)], timeout=30)
    paths = [line.strip().split(" (", 1)[0] for line in dependencies.decode().splitlines()[1:]]
    allowed = {"/usr/lib/libc++.1.dylib", "/usr/lib/libSystem.B.dylib",
               "/System/Library/Frameworks/Accelerate.framework/Versions/A/Accelerate",
               "/System/Library/Frameworks/Foundation.framework/Versions/C/Foundation",
               "/System/Library/Frameworks/CoreFoundation.framework/Versions/A/CoreFoundation",
               "/System/Library/Frameworks/Metal.framework/Versions/A/Metal",
               "/System/Library/Frameworks/MetalKit.framework/Versions/A/MetalKit",
               "/usr/lib/libobjc.A.dylib"}
    if not paths or not set(paths) <= allowed:
        raise ValueError(f"runtime has non-system or unexpected dependencies: {sorted(set(paths) - allowed)}")
    load_commands, _ = command(["/usr/bin/otool", "-l", str(binary)], timeout=30)
    versions = re.findall(r"\bminos\s+([0-9.]+)", load_commands.decode())
    if versions != ["15.0"]:
        raise ValueError("runtime minimum macOS must be exactly 15.0")
    command(["/usr/bin/codesign", "--verify", "--strict", str(binary)], timeout=30)


@contextmanager
def lock(cache):
    path = cache / "prepare.lock"
    descriptor = os.open(path, os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
    try:
        if not stat.S_ISREG(os.fstat(descriptor).st_mode):
            raise ValueError("runtime preparation lock must be a regular file")
        fcntl.flock(descriptor, fcntl.LOCK_EX)
        yield
    finally:
        os.close(descriptor)
