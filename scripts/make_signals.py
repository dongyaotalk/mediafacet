#!/usr/bin/env python3
"""Generate and verify deterministic non-musical pulse fixtures for mediafacet-decode.

Original MediaFacet test signal generator (MIT OR Apache-2.0).
Uses pure integer arithmetic so Python and Rust generate bit-identical PCM.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
FIXTURES_DIR = ROOT / "crates" / "mediafacet-decode" / "tests" / "fixtures"
MANIFEST_PATH = FIXTURES_DIR / "fixture-manifest.json"

SAMPLE_RATE = 48_000
CHANNELS = 2
BITS_PER_SAMPLE = 16
TOTAL_FRAMES = 60_000  # 1.25 s at 48 kHz
BURST_LEN = 1_200      # 25 ms at 48 kHz
WAVE_SCALE = 10_000

# (name, start_frame, len_frames, amplitude, left_periods, right_periods_with_sign)
BURSTS = [
    ("burst-a", 4_800, BURST_LEN, 20_000, (60, 32, 1), (40, 30, -1)),
    ("burst-b", 24_000, BURST_LEN, 22_000, (48, 30, 1), (48, 24, -1)),
    ("burst-c", 48_000, BURST_LEN, 18_000, (40, 24, 1), (60, 32, 1)),
]

MPEG1_L3_BITRATES_KBPS = [
    0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0
]
MPEG1_SAMPLE_RATES = [44_100, 48_000, 32_000, 0]


def trunc_div(numerator: int, denominator: int) -> int:
    """Integer division truncating toward zero, matching Rust's i64 `/` operator."""
    if numerator < 0:
        return -((-numerator) // denominator)
    return numerator // denominator


def parabolic_wave(index: int, period: int) -> int:
    """Smooth pure-integer periodic waveform in [-WAVE_SCALE, +WAVE_SCALE]."""
    half = period // 2
    phase = index % period
    if phase < half:
        return (4 * phase * (half - phase) * WAVE_SCALE) // (half * half)
    q = phase - half
    return -((4 * q * (half - q) * WAVE_SCALE) // (half * half))


def generate_pcm_s16le() -> bytes:
    """Generate deterministic 48 kHz stereo s16le non-musical pulse/silence PCM."""
    samples = [0] * (TOTAL_FRAMES * CHANNELS)
    env_den = BURST_LEN * BURST_LEN
    for _name, start, length, amp, (lp1, lp2, lsign), (rp1, rp2, rsign) in BURSTS:
        for i in range(length):
            env_num = 4 * i * (length - i)  # 0..=length^2
            left_carrier = parabolic_wave(i, lp1) + lsign * parabolic_wave(i, lp2)
            right_carrier = rsign * parabolic_wave(i, rp1) + parabolic_wave(i, rp2)
            left_val = trunc_div(left_carrier * amp * env_num, 2 * WAVE_SCALE * env_den)
            right_val = trunc_div(right_carrier * amp * env_num, 2 * WAVE_SCALE * env_den)
            frame = start + i
            samples[frame * 2] = max(-32768, min(32767, left_val))
            samples[frame * 2 + 1] = max(-32768, min(32767, right_val))
    return struct.pack(f"<{len(samples)}h", *samples)


def build_wav_bytes(pcm: bytes) -> bytes:
    """Wrap raw 48 kHz stereo s16le PCM in a canonical 44-byte RIFF WAVE header."""
    block_align = CHANNELS * (BITS_PER_SAMPLE // 8)
    byte_rate = SAMPLE_RATE * block_align
    data_size = len(pcm)
    riff_size = 36 + data_size
    header = struct.pack(
        "<4sI4s4sIHHIIHH4sI",
        b"RIFF",
        riff_size,
        b"WAVE",
        b"fmt ",
        16,
        1,  # PCM
        CHANNELS,
        SAMPLE_RATE,
        byte_rate,
        block_align,
        BITS_PER_SAMPLE,
        b"data",
        data_size,
    )
    return header + pcm


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def parse_mpeg1_l3_frames(data: bytes) -> tuple[int, list[int], list[int]]:
    """Parse MPEG-1 Layer III frames; return (total_frames, all_bitrates, audio_bitrates)."""
    offset = 0
    if len(data) >= 10 and data[:3] == b"ID3":
        size = (
            ((data[6] & 0x7F) << 21)
            | ((data[7] & 0x7F) << 14)
            | ((data[8] & 0x7F) << 7)
            | (data[9] & 0x7F)
        )
        footer = 10 if data[3] == 4 and (data[5] & 0x10) else 0
        offset = 10 + size + footer

    total_frames = 0
    all_bitrates: set[int] = set()
    audio_bitrates: set[int] = set()
    while offset + 4 <= len(data):
        b0, b1, b2, b3 = data[offset : offset + 4]
        if b0 != 0xFF or (b1 & 0xE0) != 0xE0:
            raise ValueError(f"lost MPEG frame sync at byte {offset}")
        version_id = (b1 >> 3) & 0x03
        layer = (b1 >> 1) & 0x03
        bitrate_idx = (b2 >> 4) & 0x0F
        sr_idx = (b2 >> 2) & 0x03
        padding = (b2 >> 1) & 0x01
        if version_id != 3 or layer != 1:
            raise ValueError(f"unexpected MPEG version/layer at byte {offset}")
        bitrate = MPEG1_L3_BITRATES_KBPS[bitrate_idx]
        sr = MPEG1_SAMPLE_RATES[sr_idx]
        if bitrate == 0 or sr == 0:
            raise ValueError(f"invalid MPEG bitrate/sample rate at byte {offset}")
        frame_len = (144_000 * bitrate) // sr + padding
        if offset + frame_len > len(data):
            raise ValueError(f"truncated MPEG frame at byte {offset}")
        frame_bytes = data[offset : offset + frame_len]
        is_info_tag = total_frames == 0 and (b"Xing" in frame_bytes[:48] or b"Info" in frame_bytes[:48])
        all_bitrates.add(bitrate)
        if not is_info_tag:
            audio_bitrates.add(bitrate)
        total_frames += 1
        offset += frame_len

    if offset != len(data):
        raise ValueError(f"trailing unparsed bytes in MP3: {len(data) - offset}")
    return total_frames, sorted(all_bitrates), sorted(audio_bitrates)


def tool_version(cmd: list[str]) -> str:
    output = subprocess.check_output(cmd, text=True, stderr=subprocess.STDOUT)
    first = output.strip().splitlines()[0].strip()
    return first


def run_checked(cmd: list[str]) -> None:
    subprocess.run(cmd, check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)


def generate() -> int:
    FIXTURES_DIR.mkdir(parents=True, exist_ok=True)
    pcm = generate_pcm_s16le()
    wav = build_wav_bytes(pcm)
    pcm_sha = sha256_bytes(pcm)
    wav_sha = sha256_bytes(wav)

    ffmpeg_ver = tool_version(["ffmpeg", "-version"])
    lame_ver = tool_version(["lame", "--version"])

    with tempfile.TemporaryDirectory(prefix="mediafacet-signals-") as tmp:
        tmp_path = Path(tmp)
        wav_path = tmp_path / "pulse.wav"
        wav_path.write_bytes(wav)

        flac_path = FIXTURES_DIR / "pulse.flac"
        mp3_cbr_path = FIXTURES_DIR / "pulse.mp3"
        mp3_vbr_path = FIXTURES_DIR / "pulse-vbr.mp3"
        m4a_path = FIXTURES_DIR / "pulse.m4a"

        flac_args = [
            "-nostdin", "-y", "-i", "<input.wav>",
            "-map_metadata", "-1", "-fflags", "+bitexact", "-flags:a", "+bitexact",
            "-c:a", "flac", "-compression_level", "5", "<output.flac>",
        ]
        run_checked([
            "ffmpeg", "-nostdin", "-y", "-i", str(wav_path),
            "-map_metadata", "-1", "-fflags", "+bitexact", "-flags:a", "+bitexact",
            "-c:a", "flac", "-compression_level", "5", str(flac_path),
        ])

        mp3_cbr_args = [
            "--silent", "--noreplaygain", "--cbr", "-b", "128",
            "<input.wav>", "<output.mp3>",
        ]
        run_checked([
            "lame", "--silent", "--noreplaygain", "--cbr", "-b", "128",
            str(wav_path), str(mp3_cbr_path),
        ])

        mp3_vbr_args = [
            "--silent", "--noreplaygain", "-V", "2",
            "<input.wav>", "<output-vbr.mp3>",
        ]
        run_checked([
            "lame", "--silent", "--noreplaygain", "-V", "2",
            str(wav_path), str(mp3_vbr_path),
        ])

        m4a_args = [
            "-nostdin", "-y", "-i", "<input.wav>",
            "-map_metadata", "-1", "-fflags", "+bitexact", "-flags:a", "+bitexact",
            "-c:a", "aac", "-profile:a", "aac_low", "-b:a", "128k",
            "-movflags", "+faststart", "<output.m4a>",
        ]
        run_checked([
            "ffmpeg", "-nostdin", "-y", "-i", str(wav_path),
            "-map_metadata", "-1", "-fflags", "+bitexact", "-flags:a", "+bitexact",
            "-c:a", "aac", "-profile:a", "aac_low", "-b:a", "128k",
            "-movflags", "+faststart", str(m4a_path),
        ])

    flac_bytes = flac_path.read_bytes()
    cbr_bytes = mp3_cbr_path.read_bytes()
    vbr_bytes = mp3_vbr_path.read_bytes()
    m4a_bytes = m4a_path.read_bytes()

    cbr_frames, _cbr_all, cbr_audio_rates = parse_mpeg1_l3_frames(cbr_bytes)
    vbr_frames, _vbr_all, vbr_audio_rates = parse_mpeg1_l3_frames(vbr_bytes)
    if len(cbr_audio_rates) != 1:
        raise RuntimeError(f"expected single CBR bitrate, got {cbr_audio_rates}")
    if len(vbr_audio_rates) < 2:
        raise RuntimeError(f"expected multiple VBR bitrates, got {vbr_audio_rates}")
    if sha256_bytes(cbr_bytes) == sha256_bytes(vbr_bytes):
        raise RuntimeError("CBR and VBR MP3 fixtures must differ")

    manifest = {
        "schema_version": 1,
        "generator": "scripts/make_signals.py",
        "license": "MIT OR Apache-2.0",
        "description": "Deterministic non-musical integer parabolic pulse/silence fixtures for MediaFacet M04.",
        "signal": {
            "sample_rate": SAMPLE_RATE,
            "channels": CHANNELS,
            "bits_per_sample": BITS_PER_SAMPLE,
            "total_frames": TOTAL_FRAMES,
            "bursts": [
                {
                    "name": name,
                    "start_frame": start,
                    "length_frames": length,
                    "amplitude": amp,
                    "left_periods": [lp1, lp2, lsign],
                    "right_periods": [rp1, rp2, rsign],
                }
                for name, start, length, amp, (lp1, lp2, lsign), (rp1, rp2, rsign) in BURSTS
            ],
            "pcm_s16le_bytes": len(pcm),
            "pcm_s16le_sha256": pcm_sha,
            "wav_bytes": len(wav),
            "wav_sha256": wav_sha,
        },
        "encoders": {
            "ffmpeg": ffmpeg_ver,
            "lame": lame_ver,
        },
        "fixtures": [
            {
                "filename": "pulse.flac",
                "container": "flac",
                "codec": "flac",
                "profile": "lossless-16bit",
                "mode": "lossless",
                "conditional_feature": None,
                "encoder": ffmpeg_ver,
                "arguments": flac_args,
                "source_frames": TOTAL_FRAMES,
                "bytes": len(flac_bytes),
                "sha256": sha256_bytes(flac_bytes),
                "assertion_kind": "exact-lossless-pcm",
            },
            {
                "filename": "pulse.mp3",
                "container": "mp3",
                "codec": "mp3",
                "profile": "mpeg1-layer3-cbr",
                "mode": "cbr",
                "conditional_feature": None,
                "encoder": lame_ver,
                "arguments": mp3_cbr_args,
                "source_frames": TOTAL_FRAMES,
                "bytes": len(cbr_bytes),
                "sha256": sha256_bytes(cbr_bytes),
                "mpeg_frame_count": cbr_frames,
                "mpeg_audio_bitrates_kbps": cbr_audio_rates,
                "assertion_kind": "lossy-energy-and-seek",
            },
            {
                "filename": "pulse-vbr.mp3",
                "container": "mp3",
                "codec": "mp3",
                "profile": "mpeg1-layer3-vbr",
                "mode": "vbr",
                "conditional_feature": None,
                "encoder": lame_ver,
                "arguments": mp3_vbr_args,
                "source_frames": TOTAL_FRAMES,
                "bytes": len(vbr_bytes),
                "sha256": sha256_bytes(vbr_bytes),
                "mpeg_frame_count": vbr_frames,
                "mpeg_audio_bitrates_kbps": vbr_audio_rates,
                "assertion_kind": "lossy-energy-and-seek",
            },
            {
                "filename": "pulse.m4a",
                "container": "isomp4",
                "codec": "aac-lc",
                "profile": "aac-lc",
                "mode": "lossy-conditional",
                "conditional_feature": "aac",
                "encoder": ffmpeg_ver,
                "arguments": m4a_args,
                "source_frames": TOTAL_FRAMES,
                "bytes": len(m4a_bytes),
                "sha256": sha256_bytes(m4a_bytes),
                "assertion_kind": "lossy-energy-and-seek",
            },
        ],
    }

    MANIFEST_PATH.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    print(f"Generated 4 fixtures and {MANIFEST_PATH.relative_to(ROOT)}")
    return 0


def check() -> int:
    manifest = json.loads(MANIFEST_PATH.read_text(encoding="utf-8"))
    pcm = generate_pcm_s16le()
    wav = build_wav_bytes(pcm)
    sig = manifest["signal"]
    assert sig["sample_rate"] == SAMPLE_RATE
    assert sig["channels"] == CHANNELS
    assert sig["bits_per_sample"] == BITS_PER_SAMPLE
    assert sig["total_frames"] == TOTAL_FRAMES
    assert sig["pcm_s16le_sha256"] == sha256_bytes(pcm), "PCM digest mismatch"
    assert sig["wav_sha256"] == sha256_bytes(wav), "WAV digest mismatch"

    seen_sha: dict[str, str] = {}
    for entry in manifest["fixtures"]:
        path = FIXTURES_DIR / entry["filename"]
        data = path.read_bytes()
        assert len(data) == entry["bytes"], f"{entry['filename']}: byte length mismatch"
        digest = sha256_bytes(data)
        assert digest == entry["sha256"], f"{entry['filename']}: sha256 mismatch"
        seen_sha[entry["filename"]] = digest
        if entry["container"] == "flac":
            assert data[:4] == b"fLaC", "invalid FLAC magic"
        elif entry["container"] == "isomp4":
            assert data[4:8] == b"ftyp", "invalid ISO/MP4 ftyp magic"
        elif entry["container"] == "mp3":
            frames, _all_rates, audio_rates = parse_mpeg1_l3_frames(data)
            assert frames == entry["mpeg_frame_count"], f"{entry['filename']}: frame count mismatch"
            assert audio_rates == entry["mpeg_audio_bitrates_kbps"], (
                f"{entry['filename']}: bitrate list mismatch"
            )
            if entry["mode"] == "cbr":
                assert len(audio_rates) == 1, f"expected CBR, got {audio_rates}"
            elif entry["mode"] == "vbr":
                assert len(audio_rates) >= 2, f"expected VBR, got {audio_rates}"

    assert seen_sha["pulse.mp3"] != seen_sha["pulse-vbr.mp3"], "CBR and VBR MP3 hashes must differ"
    print(f"Verified synthetic PCM/WAV and {len(seen_sha)} fixtures against fixture-manifest.json.")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="verify committed fixtures without invoking encoders")
    args = parser.parse_args()
    return check() if args.check else generate()


if __name__ == "__main__":
    sys.exit(main())
