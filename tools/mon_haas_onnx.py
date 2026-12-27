#!/usr/bin/env python3
"""Convert Haas-ja-v1.5 to the ONNX files that the unmodified sherpa-onnx 1.13.8 can run.

This is how the files behind `haas-ja-v15-int8` in app/model-catalog/model-definitions.json
were made. The app and CI never run it. NeMo and the quantizer need different versions of
onnx, so `export` and `quantize` run in separate virtual environments (Python 3.12):

  export:           torch==2.14.0 (CPU), nemo-toolkit[asr]==2.7.3, soundfile==0.14.0
  quantize, verify: numpy==2.5.5, onnx==1.23.2, onnxruntime==1.31.1

Inputs, all Apache-2.0:

  Haas-ja-v1.5.nemo  huggingface.co/third-intelligence/Haas-ja-v1.5
                     revision 47249ad0723ee1c8863f5c992325f7e83c69c6d0
                     sha256 1c1f202b7d832883c6e12e4866ef90cf3d4c1e30a46ce4f0a4616b5b7c81289d
  Haas-ASR source    github.com/third-intelligence/Haas-ASR
                     commit e8764a8b01a3db66b1260eb43b424c3a3536828a

  python tools/mon_haas_onnx.py export <Haas-ASR> <Haas-ja-v1.5.nemo> <fp32> --audio <16 kHz mono WAV, 32 s or more>
  python tools/mon_haas_onnx.py quantize <fp32> <int8>
  python tools/mon_haas_onnx.py verify <fp32> <fp32>/encoder/encoder.onnx <int8>/encoder.int8.onnx

The export writes the `verbatim` mode. It leaves out the `intended` mode, the speaker network
(focus mode) and the custom vocabulary, which sherpa-onnx cannot run.
"""
import argparse
import shutil
import sys
import tempfile
from pathlib import Path

# sherpa-onnx 1.13.8 reads these. It allocates two decoder states of
# pred_rnn_layers x pred_hidden and takes a model with "tdt" in the url as TDT.
STATE_WIDTH = 20480
METADATA = dict(vocab_size=3072, normalize_type="per_feature", pred_rnn_layers=2, pred_hidden=STATE_WIDTH,
                subsampling_factor=8, feat_dim=128, url="https://huggingface.co/third-intelligence/Haas-ja-v1.5#tdt",
                model_type="EncDecRNNTBPEModel")


def export(source, nemo, out, audio=None):
    """Write the float32 encoder, decoder, joiner and token table."""
    import numpy as np
    import torch
    from torch import nn
    sys.path.insert(0, str(source))
    from ondevice.reference import load
    torch.manual_seed(0)
    out.mkdir(parents=True, exist_ok=True)
    ref = load(nemo)
    net, shape = ref.prednet, ref.prednet.layers[0].shape
    layers, hidden = len(net.layers), shape.hidden
    memory = shape.num_heads * shape.head_dim * shape.head_v_dim
    key, value = shape.key_dim * shape.conv_size, shape.value_dim * shape.conv_size
    width = max(memory, 2 * key + value)
    if (layers, width, ref.blank_id) != (METADATA["pred_rnn_layers"], STATE_WIDTH, METADATA["vocab_size"]):
        raise ValueError("the model differs from the metadata")

    class Decoder(nn.Module):
        """One label, batch 1. The attention state travels in the two tensors that sherpa-onnx keeps for an LSTM."""

        def __init__(self):
            super().__init__()
            self.net = net

        def forward(self, targets, target_length, s0, s1):
            x = self.net.embed(targets.long())[0, 0]
            state = []
            for i in range(layers):
                c, m = s1[i, 0], s0[i, 0, :memory]
                state.append((c[:key].reshape(shape.key_dim, -1), c[key:2 * key].reshape(shape.key_dim, -1),
                              c[2 * key:2 * key + value].reshape(shape.value_dim, -1),
                              m.reshape(shape.num_heads, shape.head_dim, shape.head_v_dim)))
            x, new = self.net.step(x, tuple(state))

            def pad(t):
                return torch.cat([t, torch.zeros(width - t.shape[0])]) if t.shape[0] < width else t
            n0 = torch.stack([pad(m.reshape(-1)) for *_, m in new])[:, None]
            n1 = torch.stack([pad(torch.cat([q.reshape(-1), k.reshape(-1), v.reshape(-1)])) for q, k, v, _ in new])[:, None]
            return x[None, :, None], target_length, n0, n1

    class Joiner(nn.Module):
        def __init__(self):
            super().__init__()
            self.e, self.p, self.o = ref.joint_enc, ref.joint_pred, ref.joint_out

        def forward(self, encoder_outputs, decoder_outputs):
            f, g = self.e(encoder_outputs.transpose(1, 2))[:, :, None], self.p(decoder_outputs.transpose(1, 2))[:, None]
            return self.o(torch.relu(f + g))

    options = dict(dynamo=False, opset_version=17)
    with torch.no_grad():
        label, length = torch.tensor([[ref.blank_id]], dtype=torch.int32), torch.tensor([1], dtype=torch.int32)
        state = torch.zeros(layers, 1, width)
        torch.onnx.export(Decoder().eval(), (label, length, state, state.clone()), str(out / "decoder.onnx"),
                          input_names=["targets", "target_length", "states.1", "states.2"],
                          output_names=["outputs", "prednet_lengths", "states", "states_2"], **options)
        torch.onnx.export(Joiner().eval(), (torch.zeros(1, 1024, 1), torch.zeros(1, hidden, 1)), str(out / "joiner.onnx"),
                          input_names=["encoder_outputs", "decoder_outputs"], output_names=["outputs"],
                          dynamic_axes={"encoder_outputs": {0: "N"}, "decoder_outputs": {0: "N"}, "outputs": {0: "N"}}, **options)
    (out / "tokens.txt").write_text("".join(f"{p} {i}\n" for i, p in enumerate([*ref.vocab, "<blk>"])),
                                    encoding="utf-8", newline="\n")
    (out / "encoder").mkdir(exist_ok=True)
    # The speaker condition enters through hooks of the first layer.
    ref.encoder.layers[0]._forward_pre_hooks.clear()
    ref.encoder.layers[0]._forward_pre_hooks_with_kwargs.clear()
    ref.encoder.export(str(out / "encoder" / "encoder.onnx"), check_trace=False)
    if audio is None:
        return
    # What PyTorch computes, for `verify`, which runs without NeMo.
    import soundfile
    samples, rate = soundfile.read(audio, dtype="float32", frames=16000 * 32)
    if rate != 16000 or samples.shape != (16000 * 32,):
        raise ValueError("a 16 kHz mono WAV of at least 32 s is required")
    cases = {}
    for i, (a, b) in enumerate([(3, 12), (12, 27), (28, 32)]):
        mel = ref.features(samples[a * 16000:b * 16000])
        cases |= {f"mel{i}": mel.numpy(), f"enc{i}": ref.encode(mel).numpy()}
    sequence = [ref.blank_id, *torch.randint(0, ref.blank_id, (40,)).tolist()]
    state, decoded, joined = ref.initial_state(), [], []
    for token in sequence:
        g, state = ref.prednet_step(token, state)
        decoded.append(g.numpy())
        joined.append(ref.joint(torch.from_numpy(cases["enc0"][5]), g).numpy())
    np.savez(out / "reference.npz", seq=np.array(sequence), g=np.stack(decoded), j=np.stack(joined), **cases)


def quantize(source, out):
    """Quantize the encoder to 8 bits; the small decoder and joiner stay float32.

    Pointwise Conv1d is first rewritten as the equal MatMul, because the integer
    convolution that the quantizer makes of it is about three times slower on x64.
    """
    import onnx
    from onnx import helper, numpy_helper
    from onnxruntime.quantization import QuantType, quantize_dynamic
    out.mkdir(parents=True, exist_ok=True)
    model = onnx.load(source / "encoder" / "encoder.onnx")
    graph = model.graph
    weights = {i.name: i for i in graph.initializer}
    nodes = []
    for node in graph.node:
        weight = weights.get(node.input[1]) if node.op_type == "Conv" else None
        a = {x.name: helper.get_attribute_value(x) for x in node.attribute}
        if (weight is None or len(weight.dims) != 3 or weight.dims[2] != 1 or a.get("group", 1) != 1
                or any(a.get("pads", [])) or a.get("strides", [1]) != [1]):
            nodes.append(node)
            continue
        name = node.name or node.output[0]
        graph.initializer.append(numpy_helper.from_array(numpy_helper.to_array(weight)[:, :, 0].T.copy(), name + "/w"))
        nodes.append(helper.make_node("Transpose", [node.input[0]], [name + "/in"], name + "/t1", perm=[0, 2, 1]))
        nodes.append(helper.make_node("MatMul", [name + "/in", name + "/w"], [name + "/mm"], name + "/matmul"))
        last = name + "/mm"
        if len(node.input) > 2:
            nodes.append(helper.make_node("Add", [last, node.input[2]], [name + "/add"], name + "/bias"))
            last = name + "/add"
        nodes.append(helper.make_node("Transpose", [last], [node.output[0]], name + "/t2", perm=[0, 2, 1]))
    del graph.node[:]
    graph.node.extend(nodes)
    used = {name for node in graph.node for name in node.input}
    kept = [i for i in graph.initializer if i.name in used]
    del graph.initializer[:]
    graph.initializer.extend(kept)
    with tempfile.TemporaryDirectory(dir=out.parent) as temporary:
        a, b = Path(temporary) / "a.onnx", Path(temporary) / "b.onnx"
        onnx.save(model, a, save_as_external_data=True, location="a.bin")
        quantize_dynamic(a, b, op_types_to_quantize=["MatMul"], per_channel=True, weight_type=QuantType.QInt8,
                         use_external_data_format=True)
        model = onnx.load(b)
    del model.metadata_props[:]
    for key, value in METADATA.items():
        entry = model.metadata_props.add()
        entry.key, entry.value = key, str(value)
    onnx.save(model, out / "encoder.int8.onnx")
    for name in ("decoder.onnx", "joiner.onnx", "tokens.txt"):
        shutil.copyfile(source / name, out / name)


def verify(source, encoders):
    """Compare the ONNX files with the values that `export --audio` stored."""
    import numpy as np
    import onnxruntime as ort
    reference, options = np.load(source / "reference.npz"), ort.SessionOptions()
    options.intra_op_num_threads = 4

    def session(path):
        return ort.InferenceSession(str(path), options, providers=["CPUExecutionProvider"])
    decoder, joiner = session(source / "decoder.onnx"), session(source / "joiner.onnx")
    state, same, labels = [np.zeros((2, 1, STATE_WIDTH), np.float32)] * 2, 0, METADATA["vocab_size"] + 1
    frame = reference["enc0"][5].reshape(1, 1024, 1)
    for token, expected in zip(reference["seq"], reference["j"]):
        g, _, *state = decoder.run(None, {"targets": np.array([[token]], np.int32), "target_length": np.array([1], np.int32),
                                          "states.1": state[0], "states.2": state[1]})
        scores = joiner.run(None, {"encoder_outputs": frame, "decoder_outputs": g})[0].reshape(-1)
        same += scores[:labels].argmax() == expected[:labels].argmax()
    print(f"decoder and joiner: same token {same}/{len(reference['seq'])}")
    for path in encoders:
        encoder = session(path)
        names = [i.name for i in encoder.get_inputs()]
        for i in range(3):
            mel, expected = reference[f"mel{i}"], reference[f"enc{i}"]
            got, count = encoder.run(None, {names[0]: mel[None], names[1]: np.array([mel.shape[1]], np.int64)})
            got = got[0].T[:int(count[0])]
            n = min(len(got), len(expected))
            error = np.sqrt(((got[:n] - expected[:n]) ** 2).mean() / (expected[:n] ** 2).mean())
            print(f"{path.name} case {i}: frames {len(got)}/{len(expected)}, relative RMS error {error:.1e}")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    command = commands.add_parser("export")
    command.add_argument("source", type=Path)
    command.add_argument("nemo", type=Path)
    command.add_argument("out", type=Path)
    command.add_argument("--audio", type=Path)
    command = commands.add_parser("quantize")
    command.add_argument("source", type=Path)
    command.add_argument("out", type=Path)
    command = commands.add_parser("verify")
    command.add_argument("source", type=Path)
    command.add_argument("encoders", type=Path, nargs="+")
    args = parser.parse_args()
    if args.command == "export":
        export(args.source, args.nemo, args.out, args.audio)
    elif args.command == "quantize":
        quantize(args.source, args.out)
    else:
        verify(args.source, args.encoders)


if __name__ == "__main__":
    main()
