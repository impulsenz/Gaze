#!/usr/bin/env python3
"""Makes src/teach/mobilenet.onnx: the picture model that GAZE trains on your own pictures (src/teach.rs).

It is Google's MobileNetV2 as Keras publishes it (learnt on ImageNet, Apache License 2.0), without its last layer: a
picture of 224x224 (RGB, -1..1, colours first) gives 1280 numbers. The weights are Google's, unchanged; each
normalisation is only multiplied into the layer before it. Checked against Keras itself before it is written.

    pip install tensorflow-cpu onnx onnxruntime
    python3 tools/teach/mobilenet_onnx.py <width: 0.35 | 1.0> <out.onnx>
"""
import sys

import numpy as np
import onnx
import onnxruntime
import tensorflow as tf
from onnx import TensorProto, helper, numpy_helper

width, out = float(sys.argv[1]), sys.argv[2]
keras = tf.keras.applications.MobileNetV2(input_shape=(224, 224, 3), include_top=False, weights="imagenet", alpha=width, pooling="avg")
nodes, weights, name_of, pads = [], [], {}, {}


def give(name, a):
    weights.append(numpy_helper.from_array(np.ascontiguousarray(a, np.float32), name))
    return name


def sources(layer):
    return [t._keras_history.operation.name for t in tf.nest.flatten(layer.input)]


layers = {l.name: l for l in keras.layers}
after = {}
for l in keras.layers[1:]:
    for s in sources(l):
        after.setdefault(s, []).append(l)
for l in keras.layers:
    kind = type(l).__name__
    if kind == "InputLayer":
        name_of[l.name] = "picture"
        continue
    src = [name_of[s] for s in sources(l)]
    if kind == "ZeroPadding2D":
        (t, b), (le, r) = l.padding
        name_of[l.name], pads[src[0]] = src[0], [t, le, b, r]
        continue
    if kind in ("Conv2D", "DepthwiseConv2D"):
        assert not l.use_bias
        w, deep = l.get_weights()[0], kind == "DepthwiseConv2D"
        w = w.transpose(2, 3, 0, 1) if deep else w.transpose(3, 2, 0, 1)
        (norm,) = after[l.name]
        gamma, beta, mean, var = norm.get_weights()
        k = gamma / np.sqrt(var + norm.epsilon)
        if l.padding == "valid":
            p = pads.pop(src[0], [0] * 4)
        else:  # ("same": at stride 2 the odd row goes to the bottom and right)
            size = l.input.shape[1]
            n = max((int(np.ceil(size / l.strides[0])) - 1) * l.strides[0] + l.kernel_size[0] - size, 0)
            p = [n // 2, n // 2, n - n // 2, n - n // 2]
        nodes.append(helper.make_node(
            "Conv", [src[0], give(l.name + "_w", w * k[:, None, None, None]), give(l.name + "_b", beta - mean * k)], [l.name],
            kernel_shape=list(l.kernel_size), strides=list(l.strides), pads=p, group=w.shape[0] if deep else 1))
        name_of[l.name] = l.name
    elif kind == "BatchNormalization":
        name_of[l.name] = src[0]
    elif kind == "ReLU":
        nodes.append(helper.make_node("Clip", [src[0], "zero", "six"], [l.name]))
        name_of[l.name] = l.name
    elif kind == "Add":
        nodes.append(helper.make_node("Add", src, [l.name]))
        name_of[l.name] = l.name
    elif kind == "GlobalAveragePooling2D":
        nodes += [helper.make_node("GlobalAveragePool", src, ["pooled"]), helper.make_node("Flatten", ["pooled"], ["meaning"])]
    else:
        sys.exit(f"a layer this doesn't know: {kind}")
give("zero", np.array(0.0))
give("six", np.array(6.0))
f32 = TensorProto.FLOAT
graph = helper.make_graph(nodes, "mobilenet_v2", [helper.make_tensor_value_info("picture", f32, [1, 3, 224, 224])],
                          [helper.make_tensor_value_info("meaning", f32, [1, 1280])], weights)
model = helper.make_model(graph, opset_imports=[helper.make_opsetid("", 13)], ir_version=8, producer_name="gaze",
                          doc_string="MobileNetV2, ImageNet weights by Google (Keras Applications), Apache License 2.0")
onnx.checker.check_model(model)
run = onnxruntime.InferenceSession(model.SerializeToString(), providers=["CPUExecutionProvider"])
x = np.random.default_rng(0).uniform(-1, 1, (4, 224, 224, 3)).astype(np.float32)
theirs = keras.predict(x, verbose=0)
ours = np.vstack([run.run(None, {"picture": i.transpose(2, 0, 1)[None]})[0] for i in x])
worst = np.abs(theirs - ours).max()
assert worst < 1e-3, f"not the same numbers as Keras: {worst}"
onnx.save(model, out)
print(f"{out}: the same numbers as Keras (differ by {worst:.1e})")
