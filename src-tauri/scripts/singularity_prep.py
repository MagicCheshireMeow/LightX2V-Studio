#!/usr/bin/env python3
"""LightX2V Studio - MiniMax-H3 Singularity V3 一键准备脚本（随 exe 内嵌）.

阶段 1（纯标准库，无 torch 依赖）：把 ComfyUI 单文件格式的 Singularity V3 BF16
权重流式转换为 LightX2V / 原生 diffusers 格式：
  - 去掉 model.diffusion_model. 前缀；
  - 融合的 attn.qkv_proj [Q;K;V] 拆成 to_q / to_k / to_v；
  - mlp.fc1 原生为 [gate; value]，diffusers GEGLU 需要 [value; gate]（交换前后半区）；
  - time_embedder / final_layer / condition_proj / patch_proj / token_refiner 等改名；
  - 丢弃仅 ComfyUI 使用的 rope.inv_freq；
  - 写入 LightX2V prepared weights 校验所需 metadata: original / lora。
阶段 2：调用 LightX2V 自带的 AdaLN 缓存工具生成缓存（需要引擎 Python 环境）。

进度协议（由 LightX2V Studio 解析）：
  PREP_STAGE <convert|cache|done>
  PREP_PROGRESS stage=<stage> percent=<0-100> detail=<text>
  PREP_DONE 1
退出码：0 成功；2 转换失败；3 AdaLN 缓存生成/校验失败；1 其他错误。
"""

import argparse
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import time
from pathlib import Path

# ---------------------------------------------------------------------------
# 校验源权重（Singularity V3 BF16 ComfyUI 单文件，535 个张量）
# ---------------------------------------------------------------------------

PREFIX = "model.diffusion_model."
HIDDEN = 5376
HEAD_DIM_TOTAL = 7168  # 56 heads x 128
QKV_ROWS = HEAD_DIM_TOTAL * 3
FF_DIM = 14336
FF_ROWS = FF_DIM * 2
NUM_LAYERS = 50
NUM_REFINERS = 2
CONVERTED_TENSOR_COUNT = 638

BF16 = "BF16"
F32 = "F32"

BLOCK_EXPECTED = {
    "norm1.weight": (BF16, [HIDDEN]),
    "norm2.weight": (BF16, [HIDDEN]),
    "adaln_proj.linear.weight": (BF16, [96768, 2688]),
    "adaln_proj.linear.bias": (BF16, [96768]),
    "attn.qkv_proj.weight": (BF16, [QKV_ROWS, HIDDEN]),
    "attn.out_proj.weight": (BF16, [HIDDEN, HEAD_DIM_TOTAL]),
    "attn.q_norm.weight": (BF16, [128]),
    "attn.k_norm.weight": (BF16, [128]),
    "mlp.fc1.weight": (BF16, [FF_ROWS, HIDDEN]),
    "mlp.fc2.weight": (BF16, [HIDDEN, FF_DIM]),
}

REFINER_EXPECTED = {k: v for k, v in BLOCK_EXPECTED.items() if not k.startswith("adaln_proj.")}

TOP_EXPECTED = {
    "audio_patch_proj.bias": (F32, [HIDDEN]),
    "audio_patch_proj.weight": (F32, [HIDDEN, 32]),
    "condition_proj.bias": (BF16, [HIDDEN]),
    "condition_proj.weight": (BF16, [HIDDEN, 5120]),
    "final_layer.adaln_proj.linear.bias": (BF16, [10752]),
    "final_layer.adaln_proj.linear.weight": (BF16, [10752, 2688]),
    "final_layer.audio_out.bias": (F32, [32]),
    "final_layer.audio_out.weight": (F32, [32, HIDDEN]),
    "final_layer.norm.weight": (BF16, [HIDDEN]),
    "final_layer.video_out.bias": (F32, [96]),
    "final_layer.video_out.weight": (F32, [96, HIDDEN]),
    "rope.inv_freq": (F32, [16]),
    "time_embedder.proj_in.bias": (F32, [HIDDEN]),
    "time_embedder.proj_in.weight": (F32, [HIDDEN, 256]),
    "time_embedder.proj_out.bias": (F32, [2688]),
    "time_embedder.proj_out.weight": (F32, [2688, HIDDEN]),
    "token_refiner.final_norm.weight": (BF16, [HIDDEN]),
    "video_patch_proj.bias": (F32, [HIDDEN]),
    "video_patch_proj.weight": (F32, [HIDDEN, 96]),
}

TOP_MAP = {
    "audio_patch_proj.bias": "audio_proj_in.bias",
    "audio_patch_proj.weight": "audio_proj_in.weight",
    "condition_proj.bias": "context_embedder.bias",
    "condition_proj.weight": "context_embedder.weight",
    "final_layer.adaln_proj.linear.bias": "norm_out.linear.bias",
    "final_layer.adaln_proj.linear.weight": "norm_out.linear.weight",
    "final_layer.audio_out.bias": "audio_proj_out.bias",
    "final_layer.audio_out.weight": "audio_proj_out.weight",
    "final_layer.norm.weight": "norm_out.norm.weight",
    "final_layer.video_out.bias": "proj_out.bias",
    "final_layer.video_out.weight": "proj_out.weight",
    "time_embedder.proj_in.bias": "time_embedder.linear_1.bias",
    "time_embedder.proj_in.weight": "time_embedder.linear_1.weight",
    "time_embedder.proj_out.bias": "time_embedder.linear_2.bias",
    "time_embedder.proj_out.weight": "time_embedder.linear_2.weight",
    "token_refiner.final_norm.weight": "token_refiner.final_norm.weight",
    "video_patch_proj.bias": "proj_in.bias",
    "video_patch_proj.weight": "proj_in.weight",
}
DROP_TOP = {"rope.inv_freq"}

SUFFIX_MAP = {
    "attn.q_norm.weight": "attn.norm_q.weight",
    "attn.k_norm.weight": "attn.norm_k.weight",
    "attn.out_proj.weight": "attn.to_out.0.weight",
    "mlp.fc2.weight": "ff.net.2.weight",
}

NATIVE_REQUIRED_KEYS = (
    "proj_in.weight",
    "proj_in.bias",
    "audio_proj_in.weight",
    "audio_proj_in.bias",
    "context_embedder.weight",
    "context_embedder.bias",
    "time_embedder.linear_1.weight",
    "time_embedder.linear_1.bias",
    "time_embedder.linear_2.weight",
    "time_embedder.linear_2.bias",
    "norm_out.norm.weight",
    "norm_out.linear.weight",
    "norm_out.linear.bias",
    "proj_out.weight",
    "proj_out.bias",
    "audio_proj_out.weight",
    "audio_proj_out.bias",
    "token_refiner.final_norm.weight",
    "token_refiner.refiner_blocks.0.attn.to_q.weight",
    "token_refiner.refiner_blocks.1.attn.to_q.weight",
    "transformer_blocks.0.attn.to_q.weight",
    "transformer_blocks.0.attn.to_k.weight",
    "transformer_blocks.0.attn.to_v.weight",
    "transformer_blocks.0.attn.to_out.0.weight",
    "transformer_blocks.0.attn.norm_q.weight",
    "transformer_blocks.0.attn.norm_k.weight",
    "transformer_blocks.0.ff.net.0.proj.weight",
    "transformer_blocks.0.ff.net.2.weight",
    "transformer_blocks.0.adaln_proj.linear.weight",
    "transformer_blocks.0.adaln_proj.linear.bias",
    "transformer_blocks.49.attn.to_q.weight",
    "transformer_blocks.49.attn.to_v.weight",
    "transformer_blocks.49.ff.net.0.proj.weight",
)


class PrepError(RuntimeError):
    def __init__(self, message, code=1):
        super().__init__(message)
        self.code = code


def log(message):
    print(f"[prep] {message}", flush=True)


def emit_stage(stage):
    print(f"PREP_STAGE {stage}", flush=True)


def emit_progress(stage, percent, detail):
    percent = max(0, min(100, int(percent)))
    print(f"PREP_PROGRESS stage={stage} percent={percent} detail={detail}", flush=True)


def _read_json_header(path, max_header=64 * 1024 * 1024):
    path = Path(path)
    size = path.stat().st_size
    if size < 10:
        raise PrepError(f"不是有效的 safetensors 文件（文件过小）：{path}", 2)
    with path.open("rb") as handle:
        head = handle.read(8)
        if len(head) < 8:
            raise PrepError(f"无法读取 safetensors 头长度：{path}", 2)
        header_len = struct.unpack("<Q", head)[0]
        if header_len == 0 or header_len > max_header or 8 + header_len > size:
            raise PrepError(
                f"safetensors 头长度异常（{header_len} 字节，文件 {size} 字节）：{path}", 2
            )
        raw = handle.read(header_len)
    try:
        header = json.loads(raw.decode("utf-8"))
    except Exception as exc:
        raise PrepError(f"safetensors 头不是有效 JSON：{path}（{exc}）", 2)
    if not isinstance(header, dict):
        raise PrepError(f"safetensors 头格式异常：{path}", 2)
    return header, 8 + header_len, size


def _strip_prefix(key):
    if not key.startswith(PREFIX):
        return None
    return key[len(PREFIX):]


def validate_source_header(header):
    """校验源权重键名/形状/dtype，返回去掉前缀后的张量表。"""
    meta = header.get("__metadata__", {})
    if not isinstance(meta, dict):
        meta = {}
    tensors = {}
    bad_prefix = []
    for key, value in header.items():
        if key == "__metadata__":
            continue
        stripped = _strip_prefix(key)
        if stripped is None:
            bad_prefix.append(key)
            continue
        tensors[stripped] = value
    if bad_prefix:
        sample = ", ".join(bad_prefix[:3])
        raise PrepError(
            "源文件不是预期的 ComfyUI 单文件格式（缺少 model.diffusion_model. 前缀，"
            f"例如 {sample}）。请确认下载的是 Singularity V3 的 BF16 原始权重。",
            2,
        )

    expected = {}
    for key, spec in TOP_EXPECTED.items():
        expected[key] = spec
    for layer in range(NUM_LAYERS):
        for suffix, spec in BLOCK_EXPECTED.items():
            expected[f"blocks.{layer}.{suffix}"] = spec
    for layer in range(NUM_REFINERS):
        for suffix, spec in REFINER_EXPECTED.items():
            expected[f"token_refiner.blocks.{layer}.{suffix}"] = spec

    missing = sorted(set(expected) - set(tensors))
    extra = sorted(set(tensors) - set(expected))
    if missing or extra:
        parts = []
        if missing:
            parts.append(f"缺少 {len(missing)} 个键（如 {', '.join(missing[:4])}）")
        if extra:
            parts.append(f"多出 {len(extra)} 个键（如 {', '.join(extra[:4])}）")
        raise PrepError(
            "源权重结构与 Singularity V3 BF16（完整 50 层）不一致：" + "；".join(parts) + "。"
            "请不要使用 int8 / pruned_int8 或已转换的权重。",
            2,
        )

    for key, (dtype, shape) in expected.items():
        info = tensors[key]
        actual_dtype = info.get("dtype")
        actual_shape = info.get("shape")
        if actual_dtype != dtype or actual_shape != shape:
            raise PrepError(
                f"源权重张量 {key} 的 dtype/shape 不符合预期："
                f"实际 {actual_dtype} {actual_shape}，期望 {dtype} {shape}。"
                "请确认是 Singularity V3 的 BF16 原始权重（不是 int8/pruned/已转换文件）。",
                2,
            )
        offsets = info.get("data_offsets")
        if (
            not isinstance(offsets, list)
            or len(offsets) != 2
            or not all(isinstance(x, int) for x in offsets)
            or offsets[0] < 0
            or offsets[1] < offsets[0]
        ):
            raise PrepError(f"源权重张量 {key} 的 data_offsets 异常：{offsets}", 2)
    if len(tensors) != 535:
        raise PrepError(f"源权重张量数量异常：{len(tensors)}（期望 535）", 2)
    return tensors, meta, expected


def native_prefix(source_base):
    """把源基准名（不含后缀）映射成原生后缀前缀。"""
    if source_base.startswith("blocks."):
        rest = source_base[len("blocks."):]
        return "transformer_blocks." + rest
    if source_base.startswith("token_refiner.blocks."):
        rest = source_base[len("token_refiner.blocks."):]
        return "token_refiner.refiner_blocks." + rest
    raise PrepError(f"无法映射的源张量前缀：{source_base}", 2)


def build_plan(tensors, header, data_start):
    """构建输出张量布局与拷贝操作列表。"""
    ops = []  # {"out_key", "dtype", "shape", "nbytes", "src": [(abs_off, nbytes), ...]}

    def src_abs(key):
        begin, end = header[key]["data_offsets"]
        return data_start + begin, end - begin

    for full_key in header:
        if full_key == "__metadata__":
            continue
        stripped = _strip_prefix(full_key)
        info = header[full_key]
        dtype = info["dtype"]
        shape = info["shape"]
        if stripped in DROP_TOP:
            continue
        if stripped in TOP_MAP:
            abs_off, length = src_abs(full_key)
            ops.append({
                "out_key": TOP_MAP[stripped],
                "dtype": dtype,
                "shape": shape,
                "nbytes": length,
                "src": [(abs_off, length)],
            })
            continue
        if stripped.startswith("blocks.") or stripped.startswith("token_refiner.blocks."):
            parts = stripped.rsplit(".", 2)
            # 统一裁出 '<base>.<suffix>'，suffix 形如 attn.qkv_proj.weight / mlp.fc1.weight
            suffix = None
            base = None
            for known_suffix in list(BLOCK_EXPECTED.keys()) + ["norm1.weight"]:
                if stripped.endswith("." + known_suffix):
                    suffix = known_suffix
                    base = stripped[: -(len(known_suffix) + 1)]
                    break
            if suffix is None:
                raise PrepError(f"无法识别的块级张量名：{stripped}", 2)
            nbase = native_prefix(base)
            abs_off, length = src_abs(full_key)
            if suffix == "attn.qkv_proj.weight":
                rows = shape[0]
                if rows != QKV_ROWS:
                    raise PrepError(f"qkv_proj 行数异常：{shape}", 2)
                chunk_bytes = length // 3
                for idx, name in enumerate(("to_q", "to_k", "to_v")):
                    ops.append({
                        "out_key": f"{nbase}.attn.{name}.weight",
                        "dtype": dtype,
                        "shape": [HEAD_DIM_TOTAL, shape[1]],
                        "nbytes": chunk_bytes,
                        "src": [(abs_off + idx * chunk_bytes, chunk_bytes)],
                    })
            elif suffix == "mlp.fc1.weight":
                if length % 2 != 0:
                    raise PrepError(f"mlp.fc1 字节数不是偶数：{length}", 2)
                half = length // 2
                # 源 [gate; value] -> 原生 diffusers [value; gate]
                ops.append({
                    "out_key": f"{nbase}.ff.net.0.proj.weight",
                    "dtype": dtype,
                    "shape": shape,
                    "nbytes": length,
                    "src": [(abs_off + half, half), (abs_off, half)],
                })
            else:
                target_suffix = SUFFIX_MAP.get(suffix, suffix)
                ops.append({
                    "out_key": f"{nbase}.{target_suffix}",
                    "dtype": dtype,
                    "shape": shape,
                    "nbytes": length,
                    "src": [(abs_off, length)],
                })
            continue
        raise PrepError(f"无法映射的源权重键：{full_key}", 2)

    # 按输出键排序能保证多次转换结果布局完全一致，也让报错更易定位。
    ops.sort(key=lambda op: op["out_key"])
    if len(ops) != CONVERTED_TENSOR_COUNT:
        raise PrepError(f"转换计划张量数量异常：{len(ops)}（期望 {CONVERTED_TENSOR_COUNT}）", 2)
    seen = set()
    for op in ops:
        if op["out_key"] in seen:
            raise PrepError(f"转换计划出现重复输出键：{op['out_key']}", 2)
        seen.add(op["out_key"])
    return ops


def validate_converted_file(path):
    """校验转换后的原生 safetensors（与 LightX2V prepared 权重要求一致）。"""
    header, data_start, file_size = _read_json_header(path, max_header=128 * 1024 * 1024)
    meta = header.get("__metadata__", {})
    if not isinstance(meta, dict):
        meta = {}
    tensors = {k: v for k, v in header.items() if k != "__metadata__"}
    if len(tensors) != CONVERTED_TENSOR_COUNT:
        raise PrepError(
            f"转换后张量数量异常：{len(tensors)}（期望 {CONVERTED_TENSOR_COUNT}）：{path}", 2
        )
    missing = [k for k in NATIVE_REQUIRED_KEYS if k not in tensors]
    if missing:
        raise PrepError(f"转换后缺少原生键：{', '.join(missing[:5])}：{path}", 2)
    if any(k.startswith("model.diffusion_model.") for k in tensors):
        raise PrepError(f"转换后仍包含 ComfyUI 前缀：{path}", 2)
    if any(k.endswith(".qkv_proj.weight") or ".mlp.fc" in k for k in tensors):
        raise PrepError(f"转换后仍包含未拆分的 ComfyUI 张量：{path}", 2)
    max_end = 0
    for key, info in tensors.items():
        offsets = info.get("data_offsets") or [0, 0]
        max_end = max(max_end, int(offsets[1]))
    if data_start + max_end > file_size:
        raise PrepError(
            f"转换后文件被截断：声明数据到 {data_start + max_end} 字节，实际 {file_size} 字节：{path}", 2
        )
    return meta, tensors


def _fmt_gb(nbytes):
    return f"{nbytes / (1024 ** 3):.2f} GB"


def _copy_region(src_f, dst_f, offset, length, state, total_bytes):
    chunk = 64 * 1024 * 1024
    src_f.seek(offset)
    remaining = length
    last_percent = state["last_percent"]
    while remaining > 0:
        data = src_f.read(min(chunk, remaining))
        if not data:
            raise PrepError("读取源文件时提前到达 EOF（文件可能损坏）", 2)
        dst_f.write(data)
        n = len(data)
        remaining -= n
        state["copied"] += n
        percent = int(state["copied"] * 100 / total_bytes) if total_bytes else 100
        if percent != last_percent:
            last_percent = percent
            state["last_percent"] = percent
            emit_progress(
                "convert",
                percent,
                f"{_fmt_gb(state['copied'])} / {_fmt_gb(total_bytes)}",
            )


def convert_source(source, output, original_name, lora_repr):
    source = Path(source)
    output = Path(output)
    if not source.is_file():
        raise PrepError(f"未找到 Singularity V3 BF16 源权重：{source}", 2)
    log(f"读取并校验源权重：{source}（{_fmt_gb(source.stat().st_size)}）")
    header, data_start, file_size = _read_json_header(source)
    tensors, _meta, _expected = validate_source_header(header)
    plan = build_plan(tensors, header, data_start)
    total_bytes = sum(op["nbytes"] for op in plan)
    log(f"校验通过：{len(tensors)} 个源张量 → {len(plan)} 个原生张量（{_fmt_gb(total_bytes)}）")

    output.parent.mkdir(parents=True, exist_ok=True)
    if output.exists():
        log(f"移除旧的转换结果：{output}")
        try:
            output.unlink()
        except Exception as exc:
            raise PrepError(f"无法移除旧的转换文件（是否被占用？）：{output}（{exc}）", 2)

    free = shutil.disk_usage(output.parent).free
    need = total_bytes + 256 * 1024 * 1024
    if free < need:
        raise PrepError(
            f"磁盘剩余空间不足：需要约 {_fmt_gb(need)}，当前仅剩 {_fmt_gb(free)}（{output.parent}）。"
            "请清理磁盘或把模型根目录移到空间更大的磁盘后重试。",
            2,
        )
    log(f"磁盘空间检查通过：剩余 {_fmt_gb(free)}，需要 {_fmt_gb(need)}")

    # 先写输出头（带 offsets），再流式拷贝 payload，最后原子替换。
    out_header = {
        "__metadata__": {
            "format": "pt",
            "original": original_name,
            "lora": lora_repr,
            "converted_from": "ComfyUI MiniMax-H3 Singularity V3 BF16",
            "converter": "LightX2V Studio singularity_prep.py",
        }
    }
    cursor = 0
    for op in plan:
        out_header[op["out_key"]] = {
            "dtype": op["dtype"],
            "shape": op["shape"],
            "data_offsets": [cursor, cursor + op["nbytes"]],
        }
        cursor += op["nbytes"]
    raw_header = json.dumps(out_header, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
    pad = (8 - (len(raw_header) % 8)) % 8
    if pad:
        raw_header += b" " * pad

    partial = output.with_name(output.name + ".partial")
    if partial.exists():
        try:
            partial.unlink()
        except Exception:
            pass
    emit_progress("convert", 0, f"0.00 GB / {_fmt_gb(total_bytes)}")
    state = {"copied": 0, "last_percent": 0}
    t0 = time.time()
    try:
        with source.open("rb") as src_f, partial.open("wb") as dst_f:
            dst_f.write(struct.pack("<Q", len(raw_header)))
            dst_f.write(raw_header)
            for op in plan:
                for offset, length in op["src"]:
                    _copy_region(src_f, dst_f, offset, length, state, total_bytes)
            dst_f.flush()
            os.fsync(dst_f.fileno())
    except Exception:
        try:
            partial.unlink()
        except Exception:
            pass
        raise

    expected_size = 8 + len(raw_header) + total_bytes
    actual_size = partial.stat().st_size
    if actual_size != expected_size:
        partial.unlink(missing_ok=True)
        raise PrepError(f"输出文件大小不一致：{actual_size} != {expected_size}", 2)
    os.replace(partial, output)
    elapsed = max(0.001, time.time() - t0)
    log(
        f"转换完成：{output}（{_fmt_gb(total_bytes)}，{elapsed:.1f}s，"
        f"{total_bytes / elapsed / (1024 ** 2):.0f} MB/s）"
    )


# ---------------------------------------------------------------------------
# 阶段 2：调用 LightX2V AdaLN 缓存工具
# ---------------------------------------------------------------------------

BLOCK_RE = re.compile(r"Built MiniMax-H3 AdaLN cache block (\d+)/(\d+)")


def _read_manifest_candidates(cache_root):
    out = []
    if not cache_root.is_dir():
        return out
    for manifest in cache_root.glob("*/manifest.json"):
        try:
            spec = json.loads(manifest.read_text(encoding="utf-8"))
        except Exception:
            continue
        out.append((manifest.parent, spec))
    return out


def _normalized_path(path):
    try:
        return os.path.normcase(str(Path(path).resolve()))
    except Exception:
        return os.path.normcase(str(Path(path)))


def find_matching_cache(model_path, output_path):
    cache_root = Path(model_path) / "adaln" / "minimax_h3"
    output = Path(output_path)
    stat = output.stat()
    target_path = _normalized_path(output)
    for cache_dir, spec in _read_manifest_candidates(cache_root):
        if int(spec.get("infer_steps", -1)) != 29:
            continue
        if abs(float(spec.get("video_flow_shift", -1)) - 12.0) > 1e-6:
            continue
        if abs(float(spec.get("audio_flow_shift", -1)) - 3.0) > 1e-6:
            continue
        if int(spec.get("num_layers", -1)) != NUM_LAYERS:
            continue
        if spec.get("lora_configs"):
            continue
        checkpoints = spec.get("checkpoint") or []
        if len(checkpoints) != 1:
            continue
        ckpt = checkpoints[0]
        if _normalized_path(ckpt.get("path", "")) != target_path:
            continue
        if int(ckpt.get("size", -1)) != stat.st_size:
            continue
        if int(ckpt.get("mtime_ns", -1)) != stat.st_mtime_ns:
            continue
        cache_file = cache_dir / "adaln_cache.safetensors"
        if not cache_file.is_file() or cache_file.stat().st_size <= 0:
            continue
        return cache_dir
    return None


def run_cache_stage(model_path, config_json, lightx2v_dir, output_path):
    model_path = Path(model_path)
    lx_dir = Path(lightx2v_dir)
    config_json = Path(config_json)
    cache_script = lx_dir / "tools" / "cache_minimax_h3_adaln" / "cache_minimax_h3_adaln.py"
    if not lx_dir.is_dir():
        raise PrepError(f"LightX2V 目录不存在：{lx_dir}。请先在「引擎与运行环境」安装/配置引擎。", 3)
    if not config_json.is_file():
        raise PrepError(
            f"缺少 Singularity V3 预设：{config_json}。请在「模型库」点击「刷新清单」让 LightX2V Studio 从仓库在线获取预设并写入引擎目录，或确认引擎目录可写。",
            3,
        )
    if not cache_script.is_file():
        raise PrepError(
            f"当前 LightX2V 目录缺少 AdaLN 缓存工具：{cache_script}。请更新 LightX2V 引擎。",
            3,
        )

    log("开始生成 AdaLN 缓存（LightX2V minimax_h3 · ref2av · 29 步预设）…")
    cmd = [
        sys.executable,
        str(cache_script),
        "--model_cls", "minimax_h3",
        "--model_path", str(model_path),
        "--config_json", str(config_json),
        "--model-variant", "ref2av",
        "--overwrite",
    ]
    env = os.environ.copy()
    pp = env.get("PYTHONPATH", "")
    env["PYTHONPATH"] = str(lx_dir) + (os.pathsep + pp if pp.strip() else "")
    env.setdefault("PYTHONUNBUFFERED", "1")
    env.setdefault("PYTHONIOENCODING", "utf-8")
    env.setdefault("PYTHONUTF8", "1")
    log(f"缓存命令：{cmd[0]} {cache_script} --model_path \"{model_path}\" --config_json \"{config_json}\" --model-variant ref2av --overwrite")
    emit_progress("cache", 0, "启动 AdaLN 缓存生成…")

    try:
        proc = subprocess.Popen(
            cmd,
            cwd=str(lx_dir),
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            encoding="utf-8",
            errors="replace",
            bufsize=1,
        )
    except Exception as exc:
        raise PrepError(f"无法启动 AdaLN 缓存进程：{exc}", 3)

    last_percent = -1
    assert proc.stdout is not None
    for raw_line in proc.stdout:
        line = raw_line.rstrip("\r\n")
        if not line:
            continue
        print(line, flush=True)
        match = BLOCK_RE.search(line)
        if match:
            cur, total = int(match.group(1)), int(match.group(2))
            percent = int(cur * 95 / max(1, total))
            last_percent = percent
            emit_progress("cache", percent, f"block {cur}/{total}")
    code = proc.wait()
    if code != 0:
        raise PrepError(
            "AdaLN 缓存生成失败（常见原因：当前 Python 环境未安装匹配当前设备的 PyTorch、"
            "缺少可用 GPU，或 LightX2V 依赖不完整）。请查看上方日志。",
            3,
        )

    cache_dir = find_matching_cache(model_path, output_path)
    if cache_dir is None:
        raise PrepError(
            "缓存进程已退出，但未在 "
            f"{model_path / 'adaln' / 'minimax_h3'} 找到与转换权重匹配的 AdaLN 缓存 manifest。"
            "请查看上方日志（可能是缓存配置/步数与预设不一致）。",
            3,
        )
    log(f"AdaLN 缓存已就绪：{cache_dir}")
    emit_progress("cache", 100, f"已生成：{cache_dir.name}")
    return cache_dir


def main():
    try:
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
        sys.stderr.reconfigure(encoding="utf-8", errors="replace")
    except Exception:
        pass

    parser = argparse.ArgumentParser(description="LightX2V Studio - Singularity V3 一键准备")
    parser.add_argument("--source", required=True)
    parser.add_argument("--output", required=True)
    parser.add_argument("--original-name", required=True)
    parser.add_argument("--model-path", required=True)
    parser.add_argument("--config-json", required=True)
    parser.add_argument("--lightx2v-dir", required=True)
    parser.add_argument("--skip-convert", action="store_true")
    parser.add_argument("--force-convert", action="store_true")
    args = parser.parse_args()

    source = Path(args.source)
    output = Path(args.output)

    try:
        if args.skip_convert:
            if not output.is_file():
                raise PrepError(f"跳过转换，但转换结果不存在：{output}", 2)
            log(f"已存在转换结果，跳过转换阶段：{output}")
            meta, _tensors = validate_converted_file(output)
            if meta.get("original") != args.original_name or meta.get("lora") != "[]":
                raise PrepError(
                    f"已有转换结果元数据不匹配（original={meta.get('original')!r}, lora={meta.get('lora')!r}），"
                    "请执行「重新转换」。",
                    2,
                )
        else:
            emit_stage("convert")
            convert_source(source, output, args.original_name, "[]")
            meta, _tensors = validate_converted_file(output)
            if meta.get("original") != args.original_name or meta.get("lora") != "[]":
                raise PrepError("转换后元数据校验失败（original/lora 不符合 LightX2V 预设要求）。", 2)
            emit_progress("convert", 100, "转换完成")

        emit_stage("cache")
        run_cache_stage(args.model_path, args.config_json, args.lightx2v_dir, output)
        emit_stage("done")
        emit_progress("done", 100, "已就绪，可直接生成")
        log("Singularity V3 已就绪：原生权重与 AdaLN 缓存均已生成。")
        print("PREP_DONE 1", flush=True)
        return 0
    except PrepError as exc:
        log(f"错误：{exc}")
        print(f"PREP_ERROR {exc}", flush=True)
        return exc.code
    except KeyboardInterrupt:
        log("已中断")
        return 130
    except Exception as exc:  # noqa: BLE001
        log(f"未预期错误：{type(exc).__name__}: {exc}")
        print(f"PREP_ERROR {exc}", flush=True)
        return 1


if __name__ == "__main__":
    sys.exit(main())