"""Build the three offline MON workers from reviewed, SHA-pinned upstreams.

The single-shot model packages are untouched. Sources and compiler products are
build-host caches; only signed workers, notices and their index ship in the app.
"""
import argparse
import hashlib
import json
import os
import platform
from pathlib import Path, PurePosixPath
import shutil
import subprocess
import tarfile
import tempfile
if os.name != 'nt':
    import mon_whisper_runtime as asr
else:
    # Windows consumes the shared source transformations, not the Mac builder.
    asr = None

ROOT = Path(__file__).resolve().parents[1]
LLAMA_COMMIT = "03813c56e47f6cd7a9b9bc2ad8edcebed88ce342"  # b12658
LLAMA_SHA = "4b8e4dd8627540d6bca580861455d23488f3f3ec0cdb20ee5c319f50f94c1155"
LLAMA_BYTES = 39330086
SHERPA_COMMIT = "11afbd009a7f8c08f4bcf2fc1b265d0df4670fbf"
SHERPA_LICENSE_SHA = "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30"
HEADER_SHA = "2a1b95084be8fd1deb3228fcad2fd3f7f0258b64582f7402281ec174c7b7f4ce"
# ONNX Runtime 1.28.2 (MIT), the version that the pinned sherpa-onnx packages
# bundle on macOS and Windows. The sherpa worker includes its C API headers to
# register the feature extractor's memory arena.
ONNXRUNTIME_COMMIT = "33ca9628233dc8f002435e868d4c2e9f82766ca1"  # v1.28.2
ONNXRUNTIME_HEADERS = (
    ("onnxruntime_c_api.h", 394991, "b69a133143c0da61782b2b02cc8a620d21ac139231fd211719776d10385135c1"),
    ("onnxruntime_ep_c_api.h", 152985, "db86df0f846b8d3bdbf429a5c76c5805293196575ca3c475878612591cd18e51"),
    ("onnxruntime_error_code.h", 2775, "5ce3b054e798eced8d14f5b86e98692fd33470463f96194ce0700a2d53dd8721"),
)
ONNXRUNTIME_LICENSE_BYTES = 1073
ONNXRUNTIME_LICENSE_SHA = "2f07c72751aed99790b8a4869cf2311df85a860b22ded05fa22803587a48922c"
NAMES = {"whisper": "mon-whisper-worker", "llama": "mon-llama-worker", "sherpa": "mon-sherpa-worker", "asr-transducer": "mon-transducer-worker"}
WHISPER_WHOLE_INPUT_PROTOCOL = 2


def onnxruntime_url(path):
    return f"https://raw.githubusercontent.com/microsoft/onnxruntime/{ONNXRUNTIME_COMMIT}/{path}"


def onnxruntime_header_url(name):
    return onnxruntime_url(f"include/onnxruntime/core/session/{name}")


def verify_whisper_protocol(worker):
    """Exercise both entries of the packaged worker without loading a model."""
    worker = Path(worker).resolve(strict=True)
    environment = {"LC_ALL": "C", "PATH": "/usr/bin:/bin:/usr/sbin:/sbin"}
    if os.name == "nt":
        environment = {key: os.environ[key] for key in ("SystemRoot", "WINDIR") if key in os.environ}
    resident = {"protocol": 1, "id": 1}
    whole = {"protocol": 1, "attemptId": "00000000-0000-4000-8000-000000000000"}
    probes = (
        ("--mon-resident-v1", [dict(resident, op="init"), dict(resident, id=2, op="shutdown")],
         [dict(resident, op="ready", message="canonical_pcm_range_v1")]),
        ("--mon-whisper-whole-v1", [dict(whole, op="init", mode="whisperWholeInput"), dict(whole, op="cancel")],
         [dict(whole, op="ready", capability="whisper_whole_input_v1", resultSchemaVersion=1),
          dict(whole, op="cancelled")]),
        ("--mon-whisper-whole-v1", [dict(whole, op="init", mode="whisperWholeInputDevice"), dict(whole, op="cancel")],
         [dict(whole, op="ready", capability="whisper_whole_input_device_v1", resultSchemaVersion=1),
          dict(whole, op="cancelled")]),
    )
    with tempfile.TemporaryDirectory(prefix="mon-whisper-protocol-") as cwd:
        for flag, requests, expected in probes:
            payload = "".join(json.dumps(message) + "\n" for message in requests).encode("utf-8")
            result = subprocess.run([str(worker), flag], input=payload, stdout=subprocess.PIPE,
                                    stderr=subprocess.DEVNULL, env=environment, cwd=cwd, timeout=15)
            if result.returncode or len(result.stdout) > 4096:
                raise ValueError(f"invalid packaged Whisper protocol: {flag} ({result.returncode})")
            if [json.loads(line) for line in result.stdout.splitlines()] != expected:
                raise ValueError(f"unexpected packaged Whisper handshake: {flag}")


def checked(path, sha, size=None):
    asr.private(path)
    if (size is not None and path.stat().st_size != size) or asr.digest(path) != sha:
        raise ValueError("pinned inference source differs")


def acquire(cache, name, url, sha, size=None, supplied=None):
    target = cache / name
    if not target.exists():
        pending = cache / (name + ".pending")
        if supplied:
            checked(supplied, sha, size)
            shutil.copyfile(supplied, pending)
        else:
            asr.command(["/usr/bin/curl", "--disable", "--silent", "--show-error", "--fail", "--location", "--max-filesize", str(size or 1024*1024), url, "--output", str(pending)], timeout=180)
        checked(pending, sha, size)
        os.replace(pending, target)
    checked(target, sha, size)
    return target


def extract(archive, destination):
    destination.mkdir(mode=0o700)
    total = 0
    with tarfile.open(archive) as source:
        members = source.getmembers()
        if len(members) > 40000:
            raise ValueError("too many source members")
        for item in members:
            p = PurePosixPath(item.name)
            if p.is_absolute() or ".." in p.parts or not (item.isdir() or item.isfile()):
                raise ValueError("unsafe source member")
            total += item.size
            if total > 512*1024*1024:
                raise ValueError("source expansion exceeded")
        source.extractall(destination, filter="data")
    return next(destination.iterdir())


def replace(text, old, new):
    if text.count(old) != 1:
        raise ValueError("upstream worker patch no longer matches exactly")
    return text.replace(old, new)


def patch_whisper(root):
    source = root / "examples/cli/cli.cpp"
    text = source.read_text(encoding="utf8")
    text = replace(text, "int main(int argc, char ** argv)", "int mon_whisper(int argc, char ** argv)")
    text = replace(text, "struct whisper_context * ctx = whisper_init_from_file_with_params(params.model.c_str(), cparams);", '''static whisper_context * cached = nullptr;
    static std::string model_key;
    const std::string key = params.model + (params.use_gpu ? ":gpu" : ":cpu");
    if (cached && model_key != key) return 3;
    if (!cached) {
        const auto start = std::chrono::steady_clock::now();
        cached = whisper_init_from_file_with_params(params.model.c_str(), cparams);
        model_key = key;
        fprintf(stderr, "mon_model_load: whisper=1 load_ms=%.3f\\n", std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now()-start).count());
        if (cached) atexit([] { whisper_free(cached); });
    }
    struct whisper_context * ctx = cached;
    if (ctx) whisper_reset_timings(ctx);''')
    text = replace(text, "    whisper_free(ctx);", "    // The worker owns the model until shutdown; whisper_full resets unit state.")
    text = text.replace('#include "whisper.h"', '#include "whisper.h"\n#include <chrono>\n#include "pcm-input.hpp"')
    text = replace(text, "::read_audio_data(fname_inp, pcmf32, pcmf32s, params.diarize)", "mon_read_audio_data(fname_inp, pcmf32, pcmf32s, params.diarize)")
    source.write_text(text,encoding="utf8")
    # whisper.cpp reaches the device accessor through the Vulkan registry, which
    # also works when that backend is a DLL.
    vulkan = root / "ggml/src/ggml-vulkan/ggml-vulkan.cpp"
    text = vulkan.read_text(encoding="utf8")
    table = "static const struct ggml_backend_reg_i ggml_backend_vk_reg_i = {"
    text = replace(text, table, "void * mon_vulkan_proc_address(ggml_backend_reg_t, const char *);\n\n" + table)
    text = replace(text, "    /* .get_proc_address = */ NULL,", "    /* .get_proc_address = */ mon_vulkan_proc_address,")
    vulkan.write_text(text, encoding="utf8")
    for filename, include in (
        ("src/whisper.cpp", "../mon/whisper-device-whisper.inc"),
        ("ggml/src/ggml-vulkan/ggml-vulkan.cpp", "../../../mon/whisper-device-vulkan.inc"),
        ("ggml/src/ggml-metal/ggml-metal.cpp", "../../../mon/whisper-device-metal.inc"),
    ):
        with (root / filename).open("a", encoding="utf8") as output:
            output.write(f'\n#include "{include}"\n')
    with (root / "CMakeLists.txt").open("a") as output:
        output.write('''\nadd_executable(mon-whisper-worker examples/cli/cli.cpp mon/whisper-main.cpp mon/whisper-whole.cpp)
target_include_directories(mon-whisper-worker PRIVATE mon examples)
target_compile_definitions(mon-whisper-worker PRIVATE MON_WHOLE_DEVICE)
target_link_libraries(mon-whisper-worker PRIVATE common whisper)
target_compile_features(mon-whisper-worker PRIVATE cxx_std_17)
''')


def patch_llama(root):
    source = root / "tools/completion/completion.cpp"
    text = source.read_text(encoding="utf8")
    # completion does not forward --reasoning off to its initial template.
    # Keep generation and the vocabulary-only counter on the same settings.
    text = replace(text, "                inputs.force_pure_content = params.force_pure_content_parser;",
                   "                inputs.force_pure_content = params.force_pure_content_parser;\n                inputs.enable_thinking = params.reasoning_format != COMMON_REASONING_FORMAT_NONE;\n                inputs.chat_template_kwargs = params.default_template_kwargs;")
    # Reuse the constructor's exact model-derived sampler preparation on every
    # subsequent request too (GGUF defaults, EOG biases), while keeping the new
    # request's grammar and seed. Do not approximate those defaults in MON.
    common = root / "common/common.cpp"
    body = common.read_text(encoding="utf8")
    first = body.index("    // updates params.sampling\n")
    last = body.index("    // init the backend samplers", first)
    sampling = body[first:last].replace("params.sampling", "sparams")
    body += "\nvoid mon_request_sampling_defaults(llama_model * model, common_params_sampling & sparams) {\n    const llama_vocab * vocab = llama_model_get_vocab(model);\n" + sampling + "}\n"
    common.write_text(body,encoding="utf8")
    text = replace(text, "int llama_completion(int argc, char ** argv);", "void mon_request_sampling_defaults(llama_model *, common_params_sampling &);\nint llama_completion(int argc, char ** argv);")
    text = replace(text, "int llama_completion(int argc, char ** argv) {", """// Destroy cached GPU resources explicitly before backend static destructors.
static common_init_result_ptr mon_cached;
static bool mon_prefix_enabled=false;
static std::vector<llama_token> mon_prefix_tokens;
void mon_llama_mode(bool enabled) { mon_prefix_enabled=enabled; if(!enabled) mon_prefix_tokens.clear(); }
void mon_llama_shutdown() { mon_cached.reset(); llama_backend_free(); }

int llama_completion(int argc, char ** argv) {""")
    text = replace(text, "    common_init();", "    static const bool initialized = [] { common_init(); llama_backend_init(); return true; }();\n    (void) initialized;")
    text = replace(text, "    atexit([]() { console::cleanup(); });", "    static const bool cleanup = [] { atexit([] { console::cleanup(); }); return true; }();\n    (void) cleanup;")
    text = replace(text, '    LOG_INF("%s: load the model and apply lora adapter, if any\\n", __func__);', '    LOG_INF("%s: prepare job inference\\n", __func__);')
    text = replace(text, '    LOG_INF("%s: llama backend init\\n", __func__);', '    LOG_INF("%s: job inference backend\\n", __func__);')
    text = replace(text, "    llama_backend_init();", "    // Backend initialized once by the worker above.")
    text = replace(text, "    auto llama_init = common_init_from_params(params);", '''auto & cached = mon_cached;
    static std::string model_key;
    // The GPU probe requests an upper bound (256); admission records the
    // actual offloaded count. llama.cpp clamps both to all layers (including
    // NextN) + 1, so compare
    // effective placement rather than the original upper bound.
    const auto key_for = [&](llama_model * loaded) {
        const int layers = loaded ? std::min(params.n_gpu_layers, llama_model_n_layer(loaded) + llama_model_n_layer_nextn(loaded) + 1) : params.n_gpu_layers;
        return params.model.path + ":" + std::to_string(params.n_ctx) + ":" + std::to_string(layers);
    };
    if (cached && model_key != key_for(cached->model())) {
        LOG_ERR("%s: resident model/context/GPU placement differs from initialization\\n", __func__);
        return 3;
    }
    const bool reused_model = bool(cached);
    if (!cached) {
        cached = common_init_from_params(params);
        if (cached) model_key = key_for(cached->model());
        fprintf(stderr, "mon_model_load: llama=1\\n");
    }
    auto & llama_init = cached;''')
    text = replace(text, "    smpl  = llama_init->sampler(0);", '''    // Each request gets fresh RNG, grammar and repetition history.
    if (!ctx || !model) return 1;
    if (reused_model) mon_request_sampling_defaults(model, sparams);
    common_sampler_ptr request_sampler(common_sampler_init(model, sparams));
    smpl = request_sampler.get();
    if (!smpl) return 1;
    is_interacting = false;
    need_insert_eot = false;
    if (ctx && !mon_prefix_enabled) llama_memory_clear(llama_get_memory(ctx), true);''')
    text = replace(text, "    bool session_do_save = false;", r'''    size_t mon_system_tokens = 0;
    if (mon_prefix_enabled) {
        common_chat_templates_inputs in;
        in.use_jinja=params.use_jinja; in.force_pure_content=params.force_pure_content_parser;
        in.enable_thinking=params.reasoning_format != COMMON_REASONING_FORMAT_NONE;
        in.chat_template_kwargs=params.default_template_kwargs;
        if (!params.system_prompt.empty()) { common_chat_msg m; m.role="system"; m.content=params.system_prompt; in.messages.push_back(m); }
        in.add_generation_prompt=false;
        auto system_tokens=common_tokenize(ctx,common_chat_templates_apply(chat_templates.get(),in).prompt.str(),true,true);
        while(mon_system_tokens<system_tokens.size() && mon_system_tokens<embd_inp.size() && system_tokens[mon_system_tokens]==embd_inp[mon_system_tokens]) ++mon_system_tokens;
        size_t keep=0;
        while(keep<mon_system_tokens && keep<mon_prefix_tokens.size() && mon_prefix_tokens[keep]==embd_inp[keep]) ++keep;
        if(!llama_memory_seq_rm(mem,-1,keep ? keep-1 : 0,-1)) { llama_memory_clear(mem,true); keep=0; }
        session_tokens.assign(mon_prefix_tokens.begin(),mon_prefix_tokens.begin()+keep);
        fprintf(stderr,"mon_prefix_cache: tokens=%zu\n",keep);
    }
    bool session_do_save = false;''')
    final_return=text.rfind("    return 0;\n}")
    if final_return < 0: raise ValueError("completion return missing")
    text=text[:final_return]+"    if(mon_prefix_enabled) mon_prefix_tokens.assign(embd_inp.begin(),embd_inp.begin()+mon_system_tokens);\n"+text[final_return:]
    text = replace(text, "    llama_backend_free();", "    // Model/context lifetime belongs to the worker.")
    source.write_text(text,encoding="utf8")
    with (root / "CMakeLists.txt").open("a") as output:
        output.write('''\nadd_executable(mon-llama-worker tools/completion/completion.cpp mon/llama-main.cpp mon/llama-tokenize.cpp mon/llama-memory.cpp)
target_include_directories(mon-llama-worker PRIVATE mon common)
target_link_libraries(mon-llama-worker PRIVATE llama-common llama)
target_compile_features(mon-llama-worker PRIVATE cxx_std_17)
add_executable(mon-sherpa-worker mon/sherpa.cpp)
target_include_directories(mon-sherpa-worker PRIVATE mon)
target_compile_features(mon-sherpa-worker PRIVATE cxx_std_17)
add_executable(mon-transducer-worker mon/transducer-main.cpp)
target_include_directories(mon-transducer-worker PRIVATE mon)
target_compile_features(mon-transducer-worker PRIVATE cxx_std_17)
''')


def recipe_hash():
    h = hashlib.sha256(Path(__file__).read_bytes())
    # The pinned whisper source and shared CMake options are compiler inputs.
    h.update(Path(__file__).with_name("mon_whisper_runtime.py").read_bytes())
    for p in sorted((ROOT / "probes/inference-worker").iterdir()):
        if p.is_file() and p.suffix in (".cpp", ".hpp", ".inc"):
            h.update(p.name.encode()); h.update(p.read_bytes())
    h.update((ROOT/"third-party/notices/spdx-MIT-template.txt").read_bytes())
    return h.hexdigest()


# Every Mac that the app supports is Apple Silicon, so the workers can use the
# dot-product and half-precision instructions that all of them have.
CPU_ARCH = "-DGGML_CPU_ARM_ARCH=armv8.2-a+dotprod+fp16"


def build_options(engine):
    options = list(asr.OPTIONS) if engine == "whisper" else [v for v in asr.OPTIONS if "WHISPER" not in v]
    options = [CPU_ARCH if v.startswith("-DGGML_CPU_ARM_ARCH=") else v for v in options]
    if engine == "llama":
        # With dot product but without i8mm (M1), ggml repacks Q4_K weights into
        # a layout that reads a prompt much more slowly than the plain weights.
        options += ["-DGGML_CPU_REPACK=OFF",
                    "-DLLAMA_BUILD_COMMON=ON", "-DLLAMA_BUILD_TESTS=OFF", "-DLLAMA_BUILD_TOOLS=OFF",
                    "-DLLAMA_BUILD_EXAMPLES=OFF", "-DLLAMA_BUILD_APP=OFF", "-DLLAMA_BUILD_MTMD=OFF",
                    "-DLLAMA_OPENSSL=OFF"]
    return options


def build_identity(cmake, cache):
    """Fingerprint the compiler/SDK in the same clean environment as CMake."""
    cmake = Path(cmake).resolve()
    env = asr.environment(cmake)
    def version(*command):
        stdout, _ = asr.command(list(command), env=env, timeout=30)
        return stdout.decode("utf8", errors="replace").strip()
    return {"platform": os.sys.platform, "arch": platform.machine(),
            "image": os.environ.get("ImageVersion", "local"),
            "workspace": str(ROOT.resolve()), "cache": str(Path(cache).resolve()),
            "cmakePath": str(cmake), "cmake": version(str(cmake), "--version"),
            "clang": version("/usr/bin/clang", "--version"),
            "sdkPath": version("/usr/bin/xcrun", "--show-sdk-path"),
            "sdk": version("/usr/bin/xcrun", "--show-sdk-version"),
            "options": {engine: build_options(engine) for engine in ("whisper", "llama")}}


def build_fingerprint(stamp, identity):
    return hashlib.sha256(json.dumps({"recipe": stamp, "toolchain": identity},
                                     sort_keys=True).encode()).hexdigest()


def source_roots(sources):
    roots = {}
    for engine in ("whisper", "llama"):
        directory = sources / engine
        asr.private(directory, directory=True)
        children = list(directory.iterdir())
        if len(children) != 1:
            raise ValueError("cached inference source has an unexpected root")
        roots[engine] = asr.private(children[0], directory=True)
    return roots


def prepare_sources(cache, intermediate, fingerprint, whisper, llama, header, onnxruntime_headers):
    sources = intermediate / "sources"
    marker = sources / ".complete.json"
    if sources.exists():
        asr.private(sources, directory=True)
        if marker.is_file() and json.loads(marker.read_text(encoding="utf8")) == {"fingerprint": fingerprint}:
            return source_roots(sources)
        # An interrupted/older initialization must never be patched twice.
        shutil.rmtree(sources)
    with tempfile.TemporaryDirectory(prefix="source-prepare-", dir=cache) as temporary:
        pending = Path(temporary) / "sources"
        pending.mkdir(mode=0o700)
        roots = {"whisper": extract(whisper, pending / "whisper"),
                 "llama": extract(llama, pending / "llama")}
        for root in roots.values():
            shutil.copytree(ROOT / "probes/inference-worker", root / "mon")
            shutil.copyfile(roots["llama"] / "vendor/nlohmann/json.hpp", root / "mon/json.hpp")
            shutil.copyfile(header, root / "mon/c-api.h")
            for source in onnxruntime_headers:
                shutil.copyfile(source, root / "mon" / source.name)
        patch_whisper(roots["whisper"])
        patch_llama(roots["llama"])
        (pending / ".complete.json").write_text(json.dumps({"fingerprint": fingerprint}), encoding="utf8")
        pending.rename(sources)
    return source_roots(sources)


def publish_package(pending, package):
    """Swap only a fully checked build package, retaining the old one on failure."""
    previous = pending.with_name(pending.name + "-previous")
    try:
        if package.exists():
            asr.private(package, directory=True)
            package.rename(previous)
        pending.rename(package)
    except BaseException:
        if previous.exists() and not package.exists():
            previous.rename(package)
        raise
    if previous.exists():
        shutil.rmtree(previous)


def prepare(cache, cmake, whisper_source=None, llama_source=None, sherpa_header=None, jobs=4, sherpa_license=None, onnxruntime_files=None):
    if not isinstance(jobs, int) or not 1 <= jobs <= 64:
        raise ValueError("worker build jobs must be between 1 and 64")
    cache.mkdir(parents=True, exist_ok=True)
    cache = cache.resolve()
    cmake = Path(cmake).resolve()
    asr.private(cache, directory=True)
    with asr.lock(cache):
        package = cache / "package"
        stamp = recipe_hash()
        fingerprint = build_fingerprint(stamp, build_identity(cmake, cache))
        # Cached compiler products are reusable; signing/assembly and all
        # package checks run in a fresh stage even when a local package exists.
        downloads = cache / "downloads"
        downloads.mkdir(mode=0o700, exist_ok=True)
        asr.private(downloads, directory=True)
        whisper = acquire(downloads,"whisper-source.tar.gz",asr.SOURCE_URL,asr.SOURCE_SHA,asr.SOURCE_BYTES,whisper_source)
        llama = acquire(downloads,f"llama-source-{LLAMA_COMMIT}.tar.gz",f"https://codeload.github.com/ggml-org/llama.cpp/tar.gz/{LLAMA_COMMIT}",LLAMA_SHA,LLAMA_BYTES,llama_source)
        header = acquire(downloads,"c-api.h",f"https://raw.githubusercontent.com/k2-fsa/sherpa-onnx/{SHERPA_COMMIT}/sherpa-onnx/c-api/c-api.h",HEADER_SHA,supplied=sherpa_header)
        license_file = acquire(downloads,"sherpa-LICENSE",f"https://raw.githubusercontent.com/k2-fsa/sherpa-onnx/{SHERPA_COMMIT}/LICENSE",SHERPA_LICENSE_SHA,11358,sherpa_license)
        def supplied(name):
            return onnxruntime_files / name if onnxruntime_files else None
        onnxruntime_headers = [acquire(downloads,name,onnxruntime_header_url(name),sha,size,supplied(name))
                               for name,size,sha in ONNXRUNTIME_HEADERS]
        onnxruntime_license = acquire(downloads,"onnxruntime-LICENSE",onnxruntime_url("LICENSE"),ONNXRUNTIME_LICENSE_SHA,ONNXRUNTIME_LICENSE_BYTES,supplied("LICENSE"))
        intermediate = cache / "intermediates" / fingerprint
        intermediate.mkdir(mode=0o700, parents=True, exist_ok=True)
        asr.private(intermediate, directory=True)
        roots = prepare_sources(cache, intermediate, fingerprint, whisper, llama, header, onnxruntime_headers)
        with tempfile.TemporaryDirectory(prefix="package-prepare-", dir=cache) as temporary:
            work = Path(temporary)
            pending = work / "package"; pending.mkdir(mode=0o700)
            env = asr.environment(cmake)
            env["TMPDIR"] = str(work)
            for engine, root in roots.items():
                build = intermediate / "build" / engine
                options = build_options(engine)
                asr.command([str(cmake),"-S",str(root),"-B",str(build),*options],env=env)
                targets = [NAMES[engine]] + ([NAMES["sherpa"], NAMES["asr-transducer"]] if engine == "llama" else [])
                asr.command([str(cmake),"--build",str(build),"--target",*targets,"--parallel",str(jobs)],env=env,timeout=1800)
                for target in targets:
                    binary = build/"bin"/target
                    if not binary.exists(): binary = build/target
                    worker = pending/target
                    shutil.copyfile(binary,worker); worker.chmod(0o700)
                    asr.command(["/usr/bin/strip","-x",str(worker)])
                    asr.command(["/usr/bin/codesign","--force","--sign","-",str(worker)])
                    asr.verify_binary(worker)
            index = [{"protocol":1,"engine":engine,"name":name,"bytes":(pending/name).stat().st_size,"sha256":asr.digest(pending/name)} for engine,name in NAMES.items()]
            for item in index:
                if item["engine"] == "asr-transducer":
                    item["continuousVad"] = True
                if item["engine"] == "whisper":
                    item["whisperWholeInput"] = WHISPER_WHOLE_INPUT_PROTOCOL
            (pending/"runtime-index.json").write_text(json.dumps(index,indent=2)+"\n")
            (pending/"build-info.json").write_text(json.dumps({"recipeSha256":stamp,"buildFingerprint":fingerprint,"whisperCommit":asr.COMMIT,"llamaCommit":LLAMA_COMMIT,"sherpaCommit":SHERPA_COMMIT,"onnxruntimeCommit":ONNXRUNTIME_COMMIT,"protocol":1,"licenseReview":"not_verified","distributionReady":False},indent=2)+"\n")
            # Include the original source notices alongside the derived workers.
            for name, path in [("whisper-MIT.txt",roots["whisper"]/"LICENSE"),("llama-MIT.txt",roots["llama"]/"LICENSE"),("nlohmann-MIT.txt",roots["llama"]/"vendor/nlohmann/json.hpp")]:
                if name.startswith("nlohmann"):
                    header = path.read_text(encoding="utf8").split("#ifndef")[0]
                    license_text = (ROOT/"third-party/notices/spdx-MIT-template.txt").read_text(encoding="utf8").replace("<year> <copyright holders>", "2013 - 2025 Niels Lohmann")
                    (pending/name).write_text(header + "\n" + license_text)
                else: shutil.copyfile(path,pending/name)
            shutil.copyfile(license_file,pending/"sherpa-Apache-2.0.txt")
            shutil.copyfile(onnxruntime_license,pending/"onnxruntime-MIT.txt")
            # Build only publication: existing installed worker bytes live in
            # the application's hash cache and never get overwritten here.
            verify(pending)
            publish_package(pending, package)
            return package


def verify(package):
    index = json.loads((package / "runtime-index.json").read_text(encoding="utf8"))
    if len(index) != len(NAMES) or {i["engine"] for i in index} != set(NAMES):
        raise ValueError("invalid worker index")
    for item in index:
        if item["name"] != NAMES[item["engine"]] or item["protocol"] != 1:
            raise ValueError("invalid worker identity")
        if item["engine"] == "whisper":
            version = item.get("whisperWholeInput")
            if type(version) is not int or version != WHISPER_WHOLE_INPUT_PROTOCOL:
                raise ValueError("invalid Whisper whole-input capability")
        elif "whisperWholeInput" in item:
            raise ValueError("Whisper whole-input capability on another worker")
        checked(package/item["name"],item["sha256"],item["bytes"])
        asr.verify_binary(package/item["name"])
        if item["engine"] == "whisper":
            verify_whisper_protocol(package/item["name"])
    return index


def main():
    parser=argparse.ArgumentParser()
    parser.add_argument("--cache-dir",type=Path,default=ROOT/".cache/inference-runtime")
    parser.add_argument("--cmake",type=Path,default=Path(shutil.which("cmake") or "/usr/bin/cmake"))
    parser.add_argument("--whisper-source",type=Path)
    parser.add_argument("--llama-source",type=Path)
    parser.add_argument("--sherpa-header",type=Path)
    parser.add_argument("--sherpa-license",type=Path)
    parser.add_argument("--onnxruntime-files",type=Path,help="directory with the pinned ONNX Runtime headers and LICENSE")
    parser.add_argument("--jobs",type=int,default=4)
    args=parser.parse_args()
    print(prepare(args.cache_dir,args.cmake,args.whisper_source,args.llama_source,args.sherpa_header,args.jobs,args.sherpa_license,args.onnxruntime_files))

if __name__ == "__main__": main()
