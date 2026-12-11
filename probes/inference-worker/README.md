# Job-owned inference workers

MON starts a worker lazily for a job and keeps it until that job pauses,
finishes, fails or is cancelled. Every job fixes a `residentRuntime` snapshot. A
job without one cannot run or be retried: MON rejects it before it launches an
engine. The snapshot is path-free and freezes the exact signed worker SHA-256.
Installed workers live under the storage root's `inference-runtimes/<sha256>/`
directory and survive app updates. Backups retain the identity, not executable
bytes. A missing version fails explicitly; MON never substitutes a different
worker or execution mode.

The installation check of a model package uses the same bundled worker as a job,
in a session of its own, with the model files and libraries of that package.
Official packages hold no engine executable. A package installed by an earlier
version may still hold one; MON verifies it with the other files and does not run
it. A Nemotron diarization package is checked through the
[diarization helper](../diarization-helper/README.md), which is also what its jobs
run.

`tools/mon_inference_runtime.py` builds offline CPU/Metal Whisper and llama
workers from the same pinned commits as the existing adapters. It patches only
model ownership and per-request reset/cleanup around the upstream CLI code.
Model-specific templates, grammar, sampling, output and bounds still use those
CLI implementations. Sherpa uses the pinned 1.13.8 C API and keeps one diarizer
and one lazily initialized feature extractor. Each feature request creates a
fresh stream. Speaker completion, voice registration and voice matching jobs
also use this job-owned extractor.

The feature extractor changes two ONNX Runtime memory settings. Neither changes
a result or the speed, and the diarizer keeps the default settings.

- The memory pattern is disabled. With it enabled, the first repeated input length
  takes a second block that stays beside the memory of the first request (about
  150 MiB more for a 30 s window on macOS).
- Its CPU arena starts with one block of 256 MiB. ONNX Runtime's own arena grows
  in blocks of 1, 2, 4 ... MiB, and a window of another length lands on pages of
  those blocks that no earlier request touched, so TitaNet small needed up to
  about 100 MiB more than for its first request. 256 MiB is the smallest size
  measured that kept both TitaNet small and ERes2Net base stable. Only touched
  pages become resident; on Windows the whole block counts toward the commit size
  as soon as the extractor takes it.

sherpa-onnx has no setting for the arena, so the worker registers one on the
process's ONNX Runtime environment through the ONNX Runtime C API, and the
extractor's session asks for it with `use_env_allocators`. The diarizer's
sessions do not, and keep arenas of their own. If the library of a model package
cannot register the arena, the worker logs
`mon_extractor_arena: unavailable, using the default arena: <reason>` and
extracts with the memory pattern setting alone; otherwise it logs
`mon_extractor_arena: registered first_block_mib=256`.

The pinned sherpa-onnx accepts both settings only through a `cpu:<file>` provider
string, so the worker writes `extractor-session.config` into the unit directory
while it creates the extractor and removes it afterwards.

The Whisper, llama, Sherpa and transducer workers and their notices are packaged
in `.cache/inference-runtime/package`. Build with CMake on Apple Silicon; optional
`--whisper-source`, `--llama-source`, `--sherpa-header`, `--sherpa-license` and
`--onnxruntime-files` arguments permit a completely offline build from
SHA-checked files. The macOS build hook bundles the package. Developer ID release
signing reseals each worker and updates the runtime index in the private release
copy before signing the outer application. Source license collection does not
constitute license review.

The Sherpa worker is compiled with three C API headers of ONNX Runtime 1.28.2,
the version in the pinned sherpa-onnx packages for macOS and Windows:
`onnxruntime_c_api.h`, `onnxruntime_ep_c_api.h` and `onnxruntime_error_code.h`.
Both builders fetch them and the MIT license from the commit fixed in
`tools/mon_inference_runtime.py`, check each size and SHA-256, ship the license
as `onnxruntime-MIT.txt` and record the commit in `build-info.json`.
`--onnxruntime-files` names a directory with those three headers and `LICENSE`.

## CPU instruction sets

`tools/mon_windows_workers.py` builds the Windows Whisper and llama workers with
llama.cpp's `GGML_BACKEND_DL=ON` and `GGML_CPU_ALL_VARIANTS=ON`. Each engine
ships in a folder of its own, `workers/whisper/` and `workers/llama/`, with the
engine DLLs, the Visual C++ runtime and one `ggml-cpu-<variant>.dll` per
instruction set: `x64`, `sse42`, `sandybridge`, `haswell`, `skylakex`,
`cannonlake`, `cascadelake`, `icelake` and `alderlake`. At start ggml loads the
best variant that the processor supports; a processor without AVX uses `x64`.

The Vulkan workers are the same build with `GGML_VULKAN=ON`. Each sits in its
engine's folder, shares those DLLs and adds `ggml-vulkan.dll`, the only file that
needs the system's Vulkan loader. If that DLL cannot load or finds no device,
the worker still starts and has only the CPU; MON's GPU trial then finds no
Vulkan evidence and uses the CPU worker.

The runtime index and the `residentRuntime` snapshot record the size and SHA-256
of every DLL; the DLLs of the Vulkan worker alone are listed under `gpu`. MON
installs and verifies them with the executable, in a folder named after the whole
set, and refuses a folder that holds any other DLL. The CPU worker's folder
therefore never holds the Vulkan backend. A snapshot saved without DLLs keeps
using its single executable.

The Sherpa and transducer workers do not use ggml and are unchanged. The macOS
workers target Apple Silicon only and are built with `armv8.2-a+dotprod+fp16`,
which every supported Mac has. The macOS llama worker is built with
`GGML_CPU_REPACK=OFF`: with dot product but without i8mm (M1), ggml repacks Q4_K
weights into a layout that reads a prompt at about half the speed of the plain
weights, which made a whole generation slower than the `armv8-a` build.

## Protocol

The private protocol is bounded JSON Lines on anonymous pipes, with `protocol=1`
and a monotonic request `id`. The parent sends `init`, then sequential `infer`
requests carrying `kind`, engine `args`, a canonical unit `directory` and fixed
stdout/stderr basenames. Replies are `ready`, `progress`, `done` or `error`.
`shutdown` terminates the worker. Engine output goes to the existing per-unit
files; the protocol uses a separate duplicate of stdout. A successful reply is
not a checkpoint: the parent still validates, registers and durably saves the
unit before advancing. EOF, unknown responses and mismatched IDs fail the job.

The scope is thread-local because all native job processors run synchronously
on a scheduler-owned blocking thread. It never spans jobs or replaces scheduler
ownership. `OwnedCommand` still launches the independent native guardian; its
owner channel remains separate from stdin, and closes on exec in the worker.
Cancellation drops the scope and reaps the owned group, including native calls
that cannot cooperate with cancellation. GPU trial failure alone may discard a
session and try another configuration. The successful trial stays loaded.
For llama, GPU placement identity uses the effective layer count, capped at
the loaded model's layers plus its output layer. The automatic trial's upper
bound of 256 and the saved actual count therefore share the same session when
they describe full offload. A different effective count still fails explicitly.

Run `make test-rust-focused RUST_TEST_FILTER=resident_` for lifecycle, cold resume,
identity, protocol and cancellation checks. The opt-in
`tests/test_mon_inference_runtime_native.py` compares three requests (speech,
silence, speech, or distinct JSON requests) against single-shot engines, which
are upstream CLI builds that MON does not ship, or against a new worker per
request where there is no matching engine, as for feature extraction. For feature
extraction it runs ERes2Net and, with `MON_RESIDENT_TITANET_MODEL`, TitaNet
small. Each must register its arena and then take 30 windows of 30, 30, 15, 10, 3
and 30 seconds, repeated: none may need more than 32 MiB above the first, longest
one, and the last ten may not exceed the first ten by more than 8 MiB. It checks
that diarization in the same worker is unaffected, and, with a stand-in library,
that extraction continues when the arena cannot be registered. It also covers VAD
state and Metal reuse, including the automatic trial's transition from 256
requested layers to the actual count for Qwen 3.
Its environment variables are documented at the
top of that file. Use only synthetic audio, matching pinned engine versions,
and `/usr/bin/time -l` in an environment allowing its resource queries. The test
records actual load counts, stable worker PIDs, output equality, elapsed time,
peak RSS and RSS after each unit. Smoke timings are not a controlled benchmark.

## Whisper whole-input worker

The bundled Whisper worker accepts `--mon-whisper-whole-v1` alongside
`--mon-resident-v1`. The standalone whole-input CMake test builds the same
implementation. The runtime index records `whisperWholeInput: 2` against the
digest of each bundled Whisper executable, including the Windows Vulkan
variant. Release signing refreshes the digest of the signed copy. The
application's saved resident snapshot continues to record the worker identity
used by the job. Protocol 1 keeps its original `whisperWholeInput` handshake
and also negotiates `whisperWholeInputDevice` on the same entry point. The
new mode reports the initialized device and remaining device memory before
reading audio. A null `expectedDevice` measures a prefix of up to 60 seconds.
An infer request with a fixed identity requires an exact match before reading
the complete input. The fixed whisper.cpp/ggml sources receive read-only
accessors for the initialized backend. The accessors use the Vulkan physical
device and the actual Metal device instead of GPU names or enumeration order.

The macOS and Windows package builders verify both entry points before
packaging. The Windows Vulkan handshake runs when the system loader is
available. Verify inference on a device with a Vulkan driver by setting
`MON_WHISPER_WHOLE_MODEL`, `MON_WHISPER_WHOLE_AUDIO` (a short synthetic mono
PCM16 16 kHz WAV), and
`MON_WHISPER_WHOLE_BACKEND=vulkan`, then running
`python -X utf8 tests/check_whisper_whole.py <mon-whisper-vulkan-worker.exe>`.
Record the device and driver version along with the model, worker, and audio
digests. The same test accepts `cpu` and `metal` for those builds. These
checks exercise the runtime. A job uses the whole input only when
`transcription/whisper_whole_job/admission.rs` admits it; other Whisper jobs
process the input in windows.

## Minutes token counting and prefix reuse

The pinned llama worker additionally accepts `llama_tokenize` (vocabulary-only
model, exact completion chat template, bounded JSON token count) and
`llama_prefix` (retain only matching system-prefix tokens). Normal `llama`
requests retain the original reset behavior. Both generation modes create a
fresh sampler, grammar and repetition history. The last retained token is
removed and replayed before continuing; previous user input and generated text
are removed. No session state is written to disk or shared across jobs.

Product minutes jobs plan their input with token counts from the model's own
tokenizer and reset the whole context between requests. They do not use
`llama_prefix`: the selection that could enable it from measured evidence
(`optimization-evidence.json`, which has no approved entries) is compiled only
for tests. Stored token-count memos permit read-only merge replay without loading
a model.
