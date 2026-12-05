# Job-owned inference workers

MON starts a worker lazily for a new job and keeps it until that job pauses,
finishes, fails or is cancelled. Existing jobs without `residentRuntime` retain
single-shot execution, including their retries. The optional job snapshot is
path-free and freezes the exact signed worker SHA-256. Installed workers live
under the storage root's `inference-runtimes/<sha256>/` directory and survive app
updates. Backups retain the identity, not executable bytes. A missing version
fails explicitly; MON never substitutes a different worker or execution mode.

`tools/mon_inference_runtime.py` builds offline CPU/Metal Whisper and llama
workers from the same pinned commits as the existing adapters. It patches only
model ownership and per-request reset/cleanup around the upstream CLI code.
Model-specific templates, grammar, sampling, output and bounds still use those
CLI implementations. Sherpa uses the pinned 1.13.8 C API and keeps one diarizer
and one lazily initialized feature extractor. Each feature request creates a
fresh stream. New speaker completion, voice registration and voice matching jobs also use
this job-owned extractor. The old embedding helper remains unchanged for old
jobs without a feature session.

The three static binaries and notices are packaged in
`.cache/inference-runtime/package`. Build with CMake on Apple Silicon; optional
`--whisper-source`, `--llama-source`, `--sherpa-header` and `--sherpa-license`
arguments permit a completely offline build from SHA-checked files. The macOS
build hook bundles the package. Developer ID release signing reseals each worker
and updates the runtime index in the private release copy before signing the
outer application. Source license collection does not constitute license review.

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

Run `python3 tools/mon_rust_tests.py resident_` for lifecycle, cold resume,
identity, protocol and cancellation checks. The opt-in
`tests/test_mon_inference_runtime_native.py` compares three requests (speech,
silence, speech, or distinct JSON requests) against single-shot engines. It also
covers VAD state and Metal reuse, including the automatic trial's transition
from 256 requested layers to the actual count for Qwen 3.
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
checks exercise the runtime; normal Whisper job registration still uses v4.

## Evaluated minutes optimizations

The pinned llama worker additionally accepts `llama_tokenize` (vocabulary-only
model, exact completion chat template, bounded JSON token count) and
`llama_prefix` (retain only matching system-prefix tokens). Normal `llama`
requests retain the original reset behavior. Both generation modes create a
fresh sampler, grammar and repetition history. The last retained token is
removed and replayed before continuing; previous user input and generated text
are removed. No session state is written to disk or shared across jobs.

New minutes specifications use version 8. Token-based plans and prefix reuse
require packaged evidence matching model, worker and prompt hashes, quality
checks for both CPU and Metal, and at least a 10% median speed improvement.
`optimization-evidence.json` currently contains no approved entries. Therefore
new jobs use the existing partitioning and full context reset while benefiting
from shared physical-file verification. Existing version 7 jobs remain valid.
Stored token-count memos permit read-only merge replay without loading a model.

`tools/mon_minutes_optimization_eval.py` runs synthetic short/medium/long
screening comparisons and never modifies this allowlist or real meetings. Its
report requires content review; keyword and link checks alone are insufficient
approval. The default output budget is 8192 tokens. Smaller diagnostic budgets
must be recorded and must not be presented as production qualification.
It evaluates the frozen `customPromptsV5` instructions, not the
`citationIdsV7` instructions that new jobs use by default. It reads them from
`tests/contracts/minutes-optimization-prompts.json`; a `mon-processing` test
fails when that file differs from the app.
