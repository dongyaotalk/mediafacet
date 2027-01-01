use mediafacet_core::time::{MediaTime, Rounding, TimeBase};
use mediafacet_decode::{
    BoundedDecoder, CAPABILITY_MATRIX, CapabilityAvailability, CodecKind, ContainerFormat,
    CountingReader, DecodeError, DecodeLimits, HintPolicy, OpenOptions, SourceHint,
    UnavailableReason, probe_reader, query_capability,
};
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: usize = 2;
const TOTAL_FRAMES: usize = 60_000;
const BURST_LEN: usize = 1_200;
const WAVE_SCALE: i64 = 10_000;

struct BurstSpec {
    start: usize,
    amp: i64,
    left: (usize, usize, i64),
    right: (usize, usize, i64),
}

const BURSTS: &[BurstSpec] = &[
    BurstSpec {
        start: 4_800,
        amp: 20_000,
        left: (60, 32, 1),
        right: (40, 30, -1),
    },
    BurstSpec {
        start: 24_000,
        amp: 22_000,
        left: (48, 30, 1),
        right: (48, 24, -1),
    },
    BurstSpec {
        start: 48_000,
        amp: 18_000,
        left: (40, 24, 1),
        right: (60, 32, 1),
    },
];

fn parabolic_wave(index: usize, period: usize) -> i64 {
    let half = (period / 2) as i64;
    let phase = (index % period) as i64;
    if phase < half {
        (4 * phase * (half - phase) * WAVE_SCALE) / (half * half)
    } else {
        let q = phase - half;
        -((4 * q * (half - q) * WAVE_SCALE) / (half * half))
    }
}

fn generate_pcm_samples_i16() -> Vec<i16> {
    let mut samples = vec![0i16; TOTAL_FRAMES * CHANNELS];
    let env_den = (BURST_LEN as i64) * (BURST_LEN as i64);
    for burst in BURSTS {
        for i in 0..BURST_LEN {
            let i64_i = i as i64;
            let env_num = 4 * i64_i * (BURST_LEN as i64 - i64_i);
            let left_carrier =
                parabolic_wave(i, burst.left.0) + burst.left.2 * parabolic_wave(i, burst.left.1);
            let right_carrier =
                burst.right.2 * parabolic_wave(i, burst.right.0) + parabolic_wave(i, burst.right.1);
            let left_val = (left_carrier * burst.amp * env_num) / (2 * WAVE_SCALE * env_den);
            let right_val = (right_carrier * burst.amp * env_num) / (2 * WAVE_SCALE * env_den);
            let frame = burst.start + i;
            samples[frame * 2] = left_val.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
            samples[frame * 2 + 1] =
                right_val.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
        }
    }
    samples
}

fn pcm_i16_to_le_bytes(samples: &[i16]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(samples.len() * 2);
    for &sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}

fn build_wav_s16le(sample_rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
    let pcm = pcm_i16_to_le_bytes(samples);
    let block_align = channels * 2;
    let byte_rate = sample_rate * u32::from(block_align);
    let data_size = pcm.len() as u32;
    let riff_size = 36 + data_size;
    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_size.to_le_bytes());
    out.extend_from_slice(&pcm);
    out
}

fn build_wav_custom(
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u16,
    format_tag: u16,
    payload: &[u8],
) -> Vec<u8> {
    let block_align = channels * (bits_per_sample / 8);
    let byte_rate = sample_rate * u32::from(block_align);
    let data_size = payload.len() as u32;
    let riff_size = 36 + data_size;
    let mut out = Vec::with_capacity(44 + payload.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&format_tag.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits_per_sample.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_size.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (dst, add) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *dst = dst.wrapping_add(add);
        }
    }
    let mut hex = String::with_capacity(64);
    for word in h {
        hex.push_str(&format!("{word:08x}"));
    }
    hex
}

fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn read_fixture(name: &str) -> Vec<u8> {
    std::fs::read(fixture_path(name)).expect("fixture must exist")
}

fn at_ms(ms: i64) -> MediaTime {
    MediaTime::new(ms, TimeBase::from_rate(1000).unwrap()).unwrap()
}

fn at_frame(frame: i64, rate: u32) -> MediaTime {
    MediaTime::new(frame, TimeBase::from_rate(rate).unwrap()).unwrap()
}

fn decode_all_checked(decoder: &mut BoundedDecoder) -> Vec<f32> {
    let max_frames = decoder.limits().max_frames_per_block;
    let rate = decoder.format().sample_rate;
    let channels = usize::from(decoder.format().channels);
    let mut out = Vec::new();
    let mut expected_next: Option<MediaTime> = None;

    while let Some(block) = decoder.decode_next().unwrap() {
        let frames = block.frames.get() as usize;
        assert!(frames > 0 && frames <= max_frames);
        assert_eq!(block.channels as usize, channels);
        assert_eq!(block.sample_rate, rate);
        assert_eq!(block.samples.len(), frames * channels);
        if let Some(prev_end) = expected_next {
            assert_eq!(block.start, prev_end);
        }
        expected_next = Some(block.end().unwrap());
        out.extend_from_slice(&block.samples);
    }
    // Subsequent calls after EOF must stay cleanly at None.
    assert!(decoder.decode_next().unwrap().is_none());
    out
}

fn window_rms(interleaved: &[f32], channels: usize, start_frame: usize, len_frames: usize) -> f32 {
    let start = start_frame * channels;
    let end = (start_frame + len_frames) * channels;
    let slice = &interleaved[start..end];
    let sum_sq: f64 = slice.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    (sum_sq / slice.len() as f64).sqrt() as f32
}

fn crc8_flac(data: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &byte in data {
        crc ^= byte;
        for _ in 0..8 {
            if (crc & 0x80) != 0 {
                crc = (crc << 1) ^ 0x07;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

fn crc16_flac(data: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x8005;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

/// Build a valid native FLAC stream using verbatim subframes (supports 8-bit and 24-bit tests).
fn build_verbatim_flac(
    sample_rate: u32,
    bits_per_sample: u8,
    left: &[i32],
    right: &[i32],
) -> Vec<u8> {
    assert_eq!(left.len(), right.len());
    assert_eq!(sample_rate, 48_000);
    let block_size = left.len() as u16;
    assert_eq!(block_size, 256);

    let mut out = Vec::new();
    out.extend_from_slice(b"fLaC");
    // Last metadata block (0x80) | StreamInfo (0), length 34.
    out.extend_from_slice(&[0x80, 0x00, 0x00, 34]);
    out.extend_from_slice(&block_size.to_be_bytes()); // min blocksize
    out.extend_from_slice(&block_size.to_be_bytes()); // max blocksize
    out.extend_from_slice(&[0, 0, 0]); // min framesize unknown
    out.extend_from_slice(&[0, 0, 0]); // max framesize unknown
    // 20-bit sample_rate | 3-bit (channels - 1) | 5-bit (bps - 1) | 36-bit total_samples
    let packed: u64 = (u64::from(sample_rate) << 44)
        | (1u64 << 41) // 2 channels -> 1
        | (u64::from(bits_per_sample - 1) << 36)
        | (block_size as u64);
    out.extend_from_slice(&packed.to_be_bytes());
    out.extend_from_slice(&[0u8; 16]); // MD5 = 0 (unset per FLAC spec)

    let bps_code = match bits_per_sample {
        8 => 0b001u8,
        16 => 0b100u8,
        24 => 0b110u8,
        _ => panic!("unsupported test bps"),
    };
    let mut frame = vec![
        0xff,
        0xf8,                            // fixed blocksize
        (0b1000 << 4) | 0b1010,          // blocksize=256 (1000), sample_rate=48kHz (1010)
        (0b0001 << 4) | (bps_code << 1), // stereo independent (0001), bps_code, reserved 0
        0x00,                            // UTF-8 frame number 0
    ];
    let hdr_crc = crc8_flac(&frame);
    frame.push(hdr_crc);

    for ch in [left, right] {
        frame.push(0x02); // zero pad=0, subframe type=000001 (verbatim), wasted_bits_flag=0
        for &s in ch {
            match bits_per_sample {
                8 => frame.push((s & 0xff) as u8),
                24 => {
                    frame.push(((s >> 16) & 0xff) as u8);
                    frame.push(((s >> 8) & 0xff) as u8);
                    frame.push((s & 0xff) as u8);
                }
                _ => unreachable!(),
            }
        }
    }
    let footer_crc = crc16_flac(&frame);
    frame.extend_from_slice(&footer_crc.to_be_bytes());
    out.extend_from_slice(&frame);
    out
}

fn mp4_box(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let size = (8 + payload.len()) as u32;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(fourcc);
    out.extend_from_slice(payload);
    out
}

fn build_video_only_mp4() -> Vec<u8> {
    let ftyp = mp4_box(b"ftyp", b"isom\0\0\x02\0isomiso2");
    let mut hdlr_payload = vec![0u8; 25];
    hdlr_payload[8..12].copy_from_slice(b"vide");
    let hdlr = mp4_box(b"hdlr", &hdlr_payload);
    let mdia = mp4_box(b"mdia", &hdlr);
    let trak = mp4_box(b"trak", &mdia);
    let moov = mp4_box(b"moov", &trak);
    let mdat = mp4_box(b"mdat", &[0u8; 32]);
    [ftyp, moov, mdat].concat()
}

fn prepend_id3v2(version: u8, flags: u8, payload: &[u8], body: &[u8]) -> Vec<u8> {
    let len = payload.len() as u32;
    assert!(len < (1 << 28));
    let synchsafe = [
        ((len >> 21) & 0x7f) as u8,
        ((len >> 14) & 0x7f) as u8,
        ((len >> 7) & 0x7f) as u8,
        (len & 0x7f) as u8,
    ];
    let mut out = Vec::new();
    out.extend_from_slice(b"ID3");
    out.push(version);
    out.push(0);
    out.push(flags);
    out.extend_from_slice(&synchsafe);
    out.extend_from_slice(payload);
    if version == 4 && (flags & 0x10) != 0 {
        out.extend_from_slice(b"3DI");
        out.push(version);
        out.push(0);
        out.push(flags);
        out.extend_from_slice(&synchsafe);
    }
    out.extend_from_slice(body);
    out
}

fn parse_mp3_audio_bitrates(data: &[u8]) -> Vec<u16> {
    const RATES: [u16; 16] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
    ];
    const SRS: [u32; 4] = [44_100, 48_000, 32_000, 0];
    let mut pos = 0usize;
    let mut frame_idx = 0usize;
    let mut unique = std::collections::BTreeSet::new();
    while pos + 4 <= data.len() {
        assert_eq!(data[pos], 0xff);
        assert_eq!(data[pos + 1] & 0xe0, 0xe0);
        let br = RATES[((data[pos + 2] >> 4) & 0x0f) as usize];
        let sr = SRS[((data[pos + 2] >> 2) & 0x03) as usize];
        let pad = usize::from((data[pos + 2] >> 1) & 0x01);
        let frame_len = (144_000 * usize::from(br)) / (sr as usize) + pad;
        let frame = &data[pos..pos + frame_len];
        let is_info = frame_idx == 0
            && (frame
                .windows(4)
                .take(48)
                .any(|w| w == b"Xing" || w == b"Info"));
        if !is_info {
            unique.insert(br);
        }
        frame_idx += 1;
        pos += frame_len;
    }
    assert_eq!(pos, data.len());
    unique.into_iter().collect()
}

struct UnseekableReader<'a>(&'a [u8]);

impl Read for UnseekableReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.0.len().min(buf.len());
        buf[..n].copy_from_slice(&self.0[..n]);
        self.0 = &self.0[n..];
        Ok(n)
    }
}

impl Seek for UnseekableReader<'_> {
    fn seek(&mut self, _: SeekFrom) -> io::Result<u64> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "unseekable"))
    }
}

#[test]
fn manifest_and_synthetic_signal_match_fixtures_and_distinguish_cbr_vbr() {
    let manifest_text =
        std::fs::read_to_string(fixture_path("fixture-manifest.json")).expect("manifest readable");
    let pcm_samples = generate_pcm_samples_i16();
    let pcm_bytes = pcm_i16_to_le_bytes(&pcm_samples);
    let wav_bytes = build_wav_s16le(SAMPLE_RATE, CHANNELS as u16, &pcm_samples);

    assert!(manifest_text.contains(&sha256_hex(&pcm_bytes)));
    assert!(manifest_text.contains(&sha256_hex(&wav_bytes)));

    for name in ["pulse.flac", "pulse.mp3", "pulse-vbr.mp3", "pulse.m4a"] {
        let bytes = read_fixture(name);
        let digest = sha256_hex(&bytes);
        assert!(
            manifest_text.contains(&digest),
            "manifest missing digest for {name}"
        );
    }

    let cbr = read_fixture("pulse.mp3");
    let vbr = read_fixture("pulse-vbr.mp3");
    assert_ne!(sha256_hex(&cbr), sha256_hex(&vbr));
    assert_eq!(parse_mp3_audio_bitrates(&cbr), vec![128]);
    let vbr_rates = parse_mp3_audio_bitrates(&vbr);
    assert!(
        vbr_rates.len() >= 2,
        "expected genuine VBR bitrate variation, got {vbr_rates:?}"
    );
}

#[test]
fn capability_matrix_reflects_compiled_profile() {
    assert_eq!(CAPABILITY_MATRIX.len(), 4);
    assert_eq!(
        query_capability(ContainerFormat::Wav, CodecKind::PcmS16Le),
        CapabilityAvailability::Available
    );
    assert_eq!(
        query_capability(ContainerFormat::Flac, CodecKind::Flac),
        CapabilityAvailability::Available
    );
    assert_eq!(
        query_capability(ContainerFormat::Mp3, CodecKind::Mp3),
        CapabilityAvailability::Available
    );
    assert_eq!(
        query_capability(ContainerFormat::Wav, CodecKind::Mp3),
        CapabilityAvailability::Unavailable(UnavailableReason::UnsupportedCombination)
    );
    #[cfg(not(feature = "aac"))]
    assert_eq!(
        query_capability(ContainerFormat::IsoMp4, CodecKind::AacLc),
        CapabilityAvailability::Unavailable(UnavailableReason::FeatureDisabled)
    );
    #[cfg(feature = "aac")]
    assert_eq!(
        query_capability(ContainerFormat::IsoMp4, CodecKind::AacLc),
        CapabilityAvailability::Available
    );
}

#[test]
fn wav_and_flac_16bit_decode_losslessly_with_bounded_frame_blocks() {
    let reference_i16 = generate_pcm_samples_i16();
    let wav_bytes = build_wav_s16le(SAMPLE_RATE, CHANNELS as u16, &reference_i16);
    let flac_bytes = read_fixture("pulse.flac");

    for max_frames in [256usize, 512usize] {
        let opts = OpenOptions {
            limits: DecodeLimits {
                max_frames_per_block: max_frames,
                ..DecodeLimits::default()
            },
            ..OpenOptions::default()
        };
        let mut wav_dec =
            BoundedDecoder::open(Cursor::new(wav_bytes.clone()), opts.clone()).unwrap();
        let mut flac_dec =
            BoundedDecoder::open(Cursor::new(flac_bytes.clone()), opts.clone()).unwrap();

        assert_eq!(wav_dec.format().container, ContainerFormat::Wav);
        assert_eq!(wav_dec.format().codec, CodecKind::PcmS16Le);
        assert_eq!(wav_dec.format().bits_per_sample, Some(16));
        assert_eq!(flac_dec.format().container, ContainerFormat::Flac);
        assert_eq!(flac_dec.format().codec, CodecKind::Flac);
        assert_eq!(flac_dec.format().bits_per_sample, Some(16));
        assert_eq!(
            wav_dec.selected_track().track.duration,
            Some(at_frame(TOTAL_FRAMES as i64, SAMPLE_RATE))
        );
        assert_eq!(
            flac_dec.selected_track().track.duration,
            Some(at_frame(TOTAL_FRAMES as i64, SAMPLE_RATE))
        );

        let wav_pcm = decode_all_checked(&mut wav_dec);
        let flac_pcm = decode_all_checked(&mut flac_dec);
        assert_eq!(wav_pcm.len(), TOTAL_FRAMES * CHANNELS);
        assert_eq!(wav_pcm, flac_pcm);

        for (&decoded, &expected) in wav_pcm.iter().zip(reference_i16.iter()) {
            let recovered = (decoded * 32_768.0).round() as i32;
            assert_eq!(recovered, i32::from(expected));
        }
    }
}

#[test]
fn wav_supports_mono_stereo_and_boundary_sample_rates() {
    for rate in [8_000u32, 44_100, 48_000, 96_000] {
        for channels in [1u16, 2] {
            let samples: Vec<i16> = (0..(128 * usize::from(channels)))
                .map(|i| ((i as i32 * 211) % 30_000 - 15_000) as i16)
                .collect();
            let wav = build_wav_s16le(rate, channels, &samples);
            let mut dec = BoundedDecoder::open(Cursor::new(wav), OpenOptions::default()).unwrap();
            assert_eq!(dec.format().sample_rate, rate);
            assert_eq!(dec.format().channels, channels as u8);
            let pcm = decode_all_checked(&mut dec);
            assert_eq!(pcm.len(), samples.len());
            for (&d, &e) in pcm.iter().zip(samples.iter()) {
                assert_eq!((d * 32_768.0).round() as i32, i32::from(e));
            }
        }
    }
}

#[test]
fn flac_24bit_decodes_losslessly_across_full_signed_range() {
    let mut left = vec![0i32; 256];
    let mut right = vec![0i32; 256];
    let anchors = [
        -8_388_608, -8_388_607, -1_234_567, -1, 0, 1, 1_234_567, 8_388_606, 8_388_607,
    ];
    for (i, &val) in anchors.iter().enumerate() {
        left[i] = val;
        right[i] = if val == -8_388_608 { 8_388_607 } else { -val };
    }
    let flac = build_verbatim_flac(48_000, 24, &left, &right);
    let mut dec = BoundedDecoder::open(
        Cursor::new(flac),
        OpenOptions {
            limits: DecodeLimits {
                max_frames_per_block: 64,
                ..DecodeLimits::default()
            },
            ..OpenOptions::default()
        },
    )
    .unwrap();
    assert_eq!(dec.format().bits_per_sample, Some(24));
    let pcm = decode_all_checked(&mut dec);
    assert_eq!(pcm.len(), 512);
    for i in 0..256 {
        let got_l = (pcm[i * 2] * 8_388_608.0).round() as i32;
        let got_r = (pcm[i * 2 + 1] * 8_388_608.0).round() as i32;
        assert_eq!(got_l, left[i], "left sample mismatch at frame {i}");
        assert_eq!(got_r, right[i], "right sample mismatch at frame {i}");
    }
}

#[test]
fn wav_and_flac_seeking_lands_accurately_without_stale_frames() {
    let reference = generate_pcm_samples_i16();
    let wav = build_wav_s16le(SAMPLE_RATE, CHANNELS as u16, &reference);
    let mut wav_dec = BoundedDecoder::open(
        Cursor::new(wav),
        OpenOptions {
            limits: DecodeLimits {
                max_frames_per_block: 256,
                ..DecodeLimits::default()
            },
            ..OpenOptions::default()
        },
    )
    .unwrap();

    // Decode one initial block so the staging buffer holds pending frames before seeking.
    let first = wav_dec.decode_next().unwrap().unwrap();
    assert_eq!(first.frames.get(), 256);

    for target_frame in [24_000i64, 48_000, 4_800, 0, 59_999] {
        let target = at_frame(target_frame, SAMPLE_RATE);
        let outcome = wav_dec.seek(target).unwrap();
        let landed_frame = outcome
            .landed
            .to_frames(SAMPLE_RATE, Rounding::Floor)
            .unwrap()
            .get();
        assert!((landed_frame - target_frame).abs() <= 1);
        assert_eq!(landed_frame, target_frame);

        let block = wav_dec.decode_next().unwrap().unwrap();
        assert_eq!(block.start, outcome.landed);
        let expected_slice = &reference[(target_frame as usize * 2)..][..block.samples.len()];
        for (&got, &exp) in block.samples.iter().zip(expected_slice.iter()) {
            assert_eq!((got * 32_768.0).round() as i32, i32::from(exp));
        }
    }

    assert_eq!(
        wav_dec.seek(at_frame(TOTAL_FRAMES as i64 + 1, SAMPLE_RATE)),
        Err(DecodeError::OutOfBounds)
    );

    // FLAC accurate seek lands at or before requested frame and matches lossless PCM at landed offset.
    let flac = read_fixture("pulse.flac");
    let mut flac_dec = BoundedDecoder::open(Cursor::new(flac), OpenOptions::default()).unwrap();
    let target = at_frame(24_000, SAMPLE_RATE);
    let outcome = flac_dec.seek(target).unwrap();
    assert!(outcome.landed <= target);
    let landed_frame = outcome
        .landed
        .to_frames(SAMPLE_RATE, Rounding::Floor)
        .unwrap()
        .get() as usize;
    let first_after = flac_dec.decode_next().unwrap().unwrap();
    assert_eq!(first_after.start, outcome.landed);
    let expected = &reference[(landed_frame * 2)..][..first_after.samples.len()];
    for (&got, &exp) in first_after.samples.iter().zip(expected.iter()) {
        assert_eq!((got * 32_768.0).round() as i32, i32::from(exp));
    }
}

#[test]
fn mp3_cbr_and_vbr_decode_energy_and_seek_within_100ms() {
    for name in ["pulse.mp3", "pulse-vbr.mp3"] {
        let raw = read_fixture(name);
        let opts = OpenOptions {
            limits: DecodeLimits {
                max_frames_per_block: 512,
                ..DecodeLimits::default()
            },
            ..OpenOptions::default()
        };
        let mut dec = BoundedDecoder::open(Cursor::new(raw.clone()), opts.clone()).unwrap();
        assert_eq!(dec.format().container, ContainerFormat::Mp3);
        assert_eq!(dec.format().codec, CodecKind::Mp3);
        assert_eq!(dec.format().sample_rate, SAMPLE_RATE);
        assert_eq!(dec.format().channels, CHANNELS as u8);

        let pcm = decode_all_checked(&mut dec);
        let total_frames = pcm.len() / CHANNELS;
        assert!(
            total_frames.abs_diff(TOTAL_FRAMES) <= 2_400,
            "{name}: unexpected decoded frame count {total_frames}"
        );

        // Silent windows stay quiet; all three burst windows retain strong energy.
        let silent_rms = window_rms(&pcm, CHANNELS, 10_000, 4_000);
        assert!(
            silent_rms < 0.01,
            "{name}: silent rms too high: {silent_rms}"
        );
        for burst in BURSTS {
            let rms = window_rms(&pcm, CHANNELS, burst.start, BURST_LEN);
            assert!(
                rms > 0.10,
                "{name}: burst at {} lost energy: {rms}",
                burst.start
            );
        }

        // Seek forward and backward across CBR and VBR streams.
        let mut seek_dec = BoundedDecoder::open(Cursor::new(raw), opts).unwrap();
        for (target_ms, burst_start) in [(500i64, 24_000usize), (1000, 48_000), (100, 4_800)] {
            let target = at_ms(target_ms);
            let outcome = seek_dec.seek(target).unwrap();
            assert!(outcome.landed <= target, "{name}: landed past target");
            let target_f = target
                .to_frames(SAMPLE_RATE, Rounding::Floor)
                .unwrap()
                .get();
            let landed_f = outcome
                .landed
                .to_frames(SAMPLE_RATE, Rounding::Floor)
                .unwrap()
                .get();
            let delta_frames = target_f - landed_f;
            assert!(
                delta_frames <= 4_800,
                "{name}: seek delta {delta_frames} frames exceeded 100 ms"
            );

            let first_block = seek_dec.decode_next().unwrap().unwrap();
            assert_eq!(first_after_start(&first_block), outcome.landed);
            let mut tail = first_block.samples;
            while tail.len() / CHANNELS < (delta_frames as usize) + BURST_LEN + 1024 {
                match seek_dec.decode_next().unwrap() {
                    Some(b) => tail.extend_from_slice(&b.samples),
                    None => break,
                }
            }
            let local_start = burst_start - landed_f as usize;
            let rms = window_rms(&tail, CHANNELS, local_start, BURST_LEN);
            assert!(
                rms > 0.10,
                "{name}: burst energy missing after seek to {target_ms}ms (rms={rms})"
            );
        }
    }
}

fn first_after_start(block: &mediafacet_decode::DecodedBlock) -> MediaTime {
    block.start
}

#[test]
fn id3v2_bounded_skip_and_rejection_cases() {
    let mp3 = read_fixture("pulse.mp3");
    // Embed fake MPEG sync words inside a valid ID3v2.4 tag with footer flag 0x10.
    let mut fake_sync_payload = vec![0x00u8; 64];
    fake_sync_payload[12..16].copy_from_slice(&[0xff, 0xfb, 0x90, 0x00]);
    let tagged_v24 = prepend_id3v2(4, 0x10, &fake_sync_payload, &mp3);
    let mut dec = BoundedDecoder::open(Cursor::new(tagged_v24), OpenOptions::default()).unwrap();
    assert_eq!(dec.format().container, ContainerFormat::Mp3);
    assert!(dec.decode_next().unwrap().is_some());

    // Valid ID3v2.3 without footer.
    let tagged_v23 = prepend_id3v2(3, 0x00, &[0x41; 32], &mp3);
    let mut reader = Cursor::new(tagged_v23);
    let summary = probe_reader(&mut reader, &OpenOptions::default()).unwrap();
    assert_eq!(summary.container, ContainerFormat::Mp3);
    assert_eq!(reader.position(), 0);

    // Invalid synchsafe MSB (0x80 set in size bytes).
    let mut bad_synchsafe = prepend_id3v2(3, 0x00, &[0; 16], &mp3);
    bad_synchsafe[9] |= 0x80;
    let mut bad_reader = Cursor::new(bad_synchsafe);
    bad_reader.seek(SeekFrom::Start(5)).unwrap();
    assert_eq!(
        probe_reader(&mut bad_reader, &OpenOptions::default()),
        Err(DecodeError::InvalidData)
    );
    assert_eq!(bad_reader.position(), 5);

    // Oversized ID3v2 tag rejected without reading payload.
    let mut huge_header = vec![0u8; 256];
    huge_header[0..6].copy_from_slice(&[b'I', b'D', b'3', 3, 0, 0]);
    // 131_072 bytes (0x00, 0x08, 0x00, 0x00 in synchsafe) > default 64 KiB limit.
    huge_header[6..10].copy_from_slice(&[0x00, 0x08, 0x00, 0x00]);
    let mut counting = CountingReader::new(Cursor::new(huge_header));
    counting.seek(SeekFrom::Start(19)).unwrap();
    let res = probe_reader(&mut counting, &OpenOptions::default());
    assert_eq!(
        res,
        Err(DecodeError::MetadataTooLarge {
            size: 131_072,
            limit: 64 * 1024,
        })
    );
    assert!(counting.bytes_read() <= 64);
    assert_eq!(counting.stream_position().unwrap(), 19);
}

#[test]
fn probe_and_failed_open_always_restore_reader_position_including_short_reads() {
    let flac = read_fixture("pulse.flac");
    for initial_pos in [0u64, 37] {
        // Valid probe with 7-byte short reads restores exact cursor.
        let mut short_ok = CountingReader::new(Cursor::new(flac.clone())).with_max_read_chunk(7);
        short_ok.seek(SeekFrom::Start(initial_pos)).unwrap();
        let summary = probe_reader(&mut short_ok, &OpenOptions::default()).unwrap();
        assert_eq!(summary.container, ContainerFormat::Flac);
        assert_eq!(short_ok.stream_position().unwrap(), initial_pos);

        // Failing probe on garbage restores exact cursor.
        let mut short_bad =
            CountingReader::new(Cursor::new(vec![b'x'; 256])).with_max_read_chunk(7);
        short_bad.seek(SeekFrom::Start(initial_pos)).unwrap();
        assert!(probe_reader(&mut short_bad, &OpenOptions::default()).is_err());
        assert_eq!(short_bad.stream_position().unwrap(), initial_pos);

        // Failed BoundedDecoder::open restores cursor even after Symphonia probing succeeds.
        let mut strict_reader = CountingReader::new(Cursor::new(flac.clone()));
        strict_reader.seek(SeekFrom::Start(initial_pos)).unwrap();
        let counters = strict_reader.counters();
        let strict_opts = OpenOptions {
            hint: SourceHint::new()
                .with_extension("mp3")
                .with_policy(HintPolicy::StrictExtension),
            ..OpenOptions::default()
        };
        assert_eq!(
            BoundedDecoder::open(strict_reader, strict_opts).err(),
            Some(DecodeError::ExtensionMismatch {
                hinted: "mp3".to_owned(),
                detected: ContainerFormat::Flac,
            })
        );
        assert_eq!(counters.last_position(), initial_pos);
    }

    // Unseekable source fails without consuming data.
    let mut unseekable = UnseekableReader(&flac);
    assert_eq!(
        probe_reader(&mut unseekable, &OpenOptions::default()),
        Err(DecodeError::Unseekable)
    );
    assert_eq!(unseekable.0.len(), flac.len());
}

#[test]
fn rejects_budget_exceeded_spoofed_extensions_truncated_video_metadata_and_bad_specs() {
    // 0. Invalid limits
    let bad_limits = OpenOptions {
        limits: DecodeLimits {
            max_frames_per_block: 0,
            ..DecodeLimits::default()
        },
        ..OpenOptions::default()
    };
    assert_eq!(
        probe_reader(&mut Cursor::new(read_fixture("pulse.flac")), &bad_limits),
        Err(DecodeError::InvalidLimits)
    );

    // 1. Probe read budget exceeded without reading past budget.
    let junk = vec![0x42u8; 4096];
    let probe_limit = 128u64;
    let mut budgeted = CountingReader::new(Cursor::new(junk));
    let opts = OpenOptions {
        limits: DecodeLimits {
            max_probe_bytes: probe_limit,
            ..DecodeLimits::default()
        },
        ..OpenOptions::default()
    };
    assert_eq!(
        probe_reader(&mut budgeted, &opts),
        Err(DecodeError::BudgetExceeded { limit: probe_limit })
    );
    assert!(
        budgeted.bytes_read() <= probe_limit,
        "read {} bytes > limit {probe_limit}",
        budgeted.bytes_read()
    );
    assert_eq!(budgeted.stream_position().unwrap(), 0);

    // 2. Packet read budget exceeded during decode_next.
    let wav = build_wav_s16le(SAMPLE_RATE, CHANNELS as u16, &generate_pcm_samples_i16());
    let mut tight_dec = BoundedDecoder::open(
        Cursor::new(wav.clone()),
        OpenOptions {
            limits: DecodeLimits {
                max_packet_read_bytes: 1024,
                ..DecodeLimits::default()
            },
            ..OpenOptions::default()
        },
    )
    .unwrap();
    assert_eq!(
        tight_dec.decode_next(),
        Err(DecodeError::BudgetExceeded { limit: 1024 })
    );

    // 3. Spoofed extensions on non-audio / unsupported / lone-sync payloads.
    let spoof_payloads: &[(&str, Vec<u8>)] = &[
        ("wav", b"not actually a wav file at all".to_vec()),
        ("flac", b"\x89PNG\r\n\x1a\n0000000000000000".to_vec()),
        (
            "mp3",
            b"OggS\x00\x02\x00\x00\x00\x00\x00\x00\x00\x00".to_vec(),
        ),
        (
            "wav",
            vec![0x1a, 0x45, 0xdf, 0xa3, 0x9f, 0x42, 0x86, 0x81, 0x01],
        ),
        ("mp3", {
            let mut v = vec![0u8; 1024];
            v[0..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x00]); // single fake sync word
            v
        }),
    ];
    for (ext, bytes) in spoof_payloads {
        let mut cursor = Cursor::new(bytes.clone());
        let hint_opts = OpenOptions {
            hint: SourceHint::new().with_extension(ext),
            ..OpenOptions::default()
        };
        assert!(
            probe_reader(&mut cursor, &hint_opts).is_err(),
            "spoofed .{ext} unexpectedly succeeded"
        );
        assert_eq!(cursor.position(), 0);
    }

    // Valid FLAC with wrong .mp3 hint: detected as FLAC with extension_mismatch=true under ContentFirst.
    let flac = read_fixture("pulse.flac");
    let mut wrong_ext = Cursor::new(flac.clone());
    let summary = probe_reader(
        &mut wrong_ext,
        &OpenOptions {
            hint: SourceHint::new().with_extension("mp3"),
            ..OpenOptions::default()
        },
    )
    .unwrap();
    assert_eq!(summary.container, ContainerFormat::Flac);
    assert!(summary.extension_mismatch);
    assert_eq!(wrong_ext.position(), 0);

    // 4. Empty & truncated containers.
    assert_eq!(
        probe_reader(&mut Cursor::new(Vec::<u8>::new()), &OpenOptions::default()),
        Err(DecodeError::EmptySource)
    );
    assert_eq!(
        probe_reader(
            &mut Cursor::new(wav[..20].to_vec()),
            &OpenOptions::default()
        ),
        Err(DecodeError::Truncated)
    );
    assert_eq!(
        probe_reader(
            &mut Cursor::new(wav[..1000].to_vec()),
            &OpenOptions::default()
        ),
        Err(DecodeError::Truncated)
    );
    assert_eq!(
        probe_reader(
            &mut Cursor::new(flac[..20].to_vec()),
            &OpenOptions::default()
        ),
        Err(DecodeError::Truncated)
    );
    // Truncated FLAC audio payload (cuts off last 200 bytes -> MD5 verification fails).
    let mut trunc_flac_dec = BoundedDecoder::open(
        Cursor::new(flac[..flac.len() - 200].to_vec()),
        OpenOptions::default(),
    )
    .unwrap();
    let mut flac_trunc_err = None;
    loop {
        match trunc_flac_dec.decode_next() {
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(err) => {
                flac_trunc_err = Some(err);
                break;
            }
        }
    }
    assert!(
        matches!(
            flac_trunc_err,
            Some(DecodeError::Truncated | DecodeError::InvalidData)
        ),
        "expected truncated FLAC failure, got {flac_trunc_err:?}"
    );
    // Truncated ISO/MP4
    let m4a = read_fixture("pulse.m4a");
    assert_eq!(
        probe_reader(
            &mut Cursor::new(m4a[..64].to_vec()),
            &OpenOptions::default()
        ),
        Err(DecodeError::Truncated)
    );

    // 5. Video-only containers (ISO/MP4 vide track + RIFF AVI).
    let video_mp4 = build_video_only_mp4();
    assert_eq!(
        probe_reader(&mut Cursor::new(video_mp4), &OpenOptions::default()),
        Err(DecodeError::NoSupportedTrack)
    );
    let mut avi = Vec::new();
    avi.extend_from_slice(b"RIFF");
    avi.extend_from_slice(&12u32.to_le_bytes());
    avi.extend_from_slice(b"AVI ");
    avi.extend_from_slice(&[0u8; 8]);
    assert_eq!(
        probe_reader(&mut Cursor::new(avi), &OpenOptions::default()),
        Err(DecodeError::NoSupportedTrack)
    );

    // 6. Oversized metadata in FLAC, RIFF LIST and MP4 meta.
    let mut big_flac_meta = Vec::new();
    big_flac_meta.extend_from_slice(b"fLaC");
    big_flac_meta.extend_from_slice(&[0x00, 0x00, 0x00, 34]);
    big_flac_meta.extend_from_slice(&[0u8; 34]);
    // Picture block (type 6) with length 100_000 bytes (> 64 KiB).
    big_flac_meta.extend_from_slice(&[0x86, 0x01, 0x86, 0xa0]);
    big_flac_meta.resize(big_flac_meta.len() + 100_000 + 16, 0);
    assert_eq!(
        probe_reader(&mut Cursor::new(big_flac_meta), &OpenOptions::default()),
        Err(DecodeError::MetadataTooLarge {
            size: 100_000,
            limit: 64 * 1024,
        })
    );

    let mut big_wav_list = Vec::new();
    let list_len = 70_000u32;
    let total_riff = 4 + 24 + (8 + list_len) + 12;
    big_wav_list.extend_from_slice(b"RIFF");
    big_wav_list.extend_from_slice(&total_riff.to_le_bytes());
    big_wav_list.extend_from_slice(b"WAVE");
    big_wav_list.extend_from_slice(b"fmt ");
    big_wav_list.extend_from_slice(&16u32.to_le_bytes());
    big_wav_list.extend_from_slice(&[1, 0, 1, 0, 0x80, 0xbb, 0, 0, 0, 0x77, 1, 0, 2, 0, 16, 0]);
    big_wav_list.extend_from_slice(b"LIST");
    big_wav_list.extend_from_slice(&list_len.to_le_bytes());
    big_wav_list.resize(big_wav_list.len() + list_len as usize, 0);
    big_wav_list.extend_from_slice(b"data");
    big_wav_list.extend_from_slice(&4u32.to_le_bytes());
    big_wav_list.extend_from_slice(&[0u8; 4]);
    assert_eq!(
        probe_reader(&mut Cursor::new(big_wav_list), &OpenOptions::default()),
        Err(DecodeError::MetadataTooLarge {
            size: u64::from(list_len),
            limit: 64 * 1024,
        })
    );

    let mut big_mp4_meta = mp4_box(b"ftyp", b"isom\0\0\x02\0isom");
    let big_meta_payload = vec![0u8; 70_000];
    big_mp4_meta.extend_from_slice(&mp4_box(b"meta", &big_meta_payload));
    assert_eq!(
        probe_reader(&mut Cursor::new(big_mp4_meta), &OpenOptions::default()),
        Err(DecodeError::MetadataTooLarge {
            size: 70_000,
            limit: 64 * 1024,
        })
    );

    // 7. Out-of-contract audio specs: 3ch, 4kHz, 192kHz, 8-bit WAV, 8-bit FLAC.
    let wav_3ch = build_wav_s16le(48_000, 3, &[0i16; 30]);
    assert!(matches!(
        probe_reader(&mut Cursor::new(wav_3ch), &OpenOptions::default()),
        Err(DecodeError::UnsupportedAudioSpec { channels: 3, .. })
    ));
    let wav_4k = build_wav_s16le(4_000, 1, &[0i16; 32]);
    assert!(matches!(
        probe_reader(&mut Cursor::new(wav_4k), &OpenOptions::default()),
        Err(DecodeError::UnsupportedAudioSpec {
            sample_rate: 4_000,
            ..
        })
    ));
    let wav_192k = build_wav_s16le(192_000, 2, &[0i16; 64]);
    assert!(matches!(
        probe_reader(&mut Cursor::new(wav_192k), &OpenOptions::default()),
        Err(DecodeError::UnsupportedAudioSpec {
            sample_rate: 192_000,
            ..
        })
    ));
    let wav_u8 = build_wav_custom(48_000, 1, 8, 1, &[128u8; 64]);
    assert_eq!(
        probe_reader(&mut Cursor::new(wav_u8), &OpenOptions::default()),
        Err(DecodeError::UnsupportedCodec)
    );
    let flac_8bit = build_verbatim_flac(48_000, 8, &[0i32; 256], &[0i32; 256]);
    assert!(matches!(
        probe_reader(&mut Cursor::new(flac_8bit), &OpenOptions::default()),
        Err(DecodeError::UnsupportedAudioSpec {
            bits_per_sample: Some(8),
            ..
        })
    ));
}

#[test]
fn rejects_corrupt_non_monotonic_timestamps() {
    // Build a syntactically valid 2-frame FLAC stream where frame 1 repeats frame number 0 (PTS regresses).
    let left = vec![1000i32; 256];
    let right = vec![-1000i32; 256];
    let single = build_verbatim_flac(48_000, 24, &left, &right);
    // Header is 4 ("fLaC") + 4 (block header) + 34 (StreamInfo) = 42 bytes.
    let frame0 = &single[42..];
    let mut bad_ts = single.clone();
    // Update StreamInfo total_samples from 256 to 512 so frame 1 isn't rejected for length alone.
    let packed: u64 = (48_000u64 << 44) | (1u64 << 41) | (23u64 << 36) | 512u64;
    bad_ts[18..26].copy_from_slice(&packed.to_be_bytes());
    bad_ts.extend_from_slice(frame0);

    let mut dec = BoundedDecoder::open(
        Cursor::new(bad_ts),
        OpenOptions {
            limits: DecodeLimits {
                max_frames_per_block: 256,
                ..DecodeLimits::default()
            },
            ..OpenOptions::default()
        },
    )
    .unwrap();
    let first = dec.decode_next().unwrap().unwrap();
    assert_eq!(first.start, at_frame(0, 48_000));
    assert_eq!(first.frames.get(), 256);
    assert_eq!(dec.decode_next(), Err(DecodeError::CorruptTimestamp));
}

#[cfg(not(feature = "aac"))]
#[test]
fn m4a_aac_is_disabled_in_default_profile() {
    let m4a = read_fixture("pulse.m4a");
    let mut reader = Cursor::new(m4a);
    reader.seek(SeekFrom::Start(11)).unwrap();
    assert_eq!(
        probe_reader(&mut reader, &OpenOptions::default()),
        Err(DecodeError::UnsupportedContainer)
    );
    assert_eq!(reader.position(), 11);
}

#[cfg(feature = "aac")]
#[test]
fn optional_aac_lc_in_isomp4_decodes_seeks_and_rejects_he_aac_profile() {
    let m4a = read_fixture("pulse.m4a");
    let opts = OpenOptions {
        limits: DecodeLimits {
            max_frames_per_block: 512,
            ..DecodeLimits::default()
        },
        ..OpenOptions::default()
    };
    let mut dec = BoundedDecoder::open(Cursor::new(m4a.clone()), opts.clone()).unwrap();
    assert_eq!(dec.format().container, ContainerFormat::IsoMp4);
    assert_eq!(dec.format().codec, CodecKind::AacLc);
    assert_eq!(dec.format().sample_rate, SAMPLE_RATE);
    assert_eq!(dec.format().channels, CHANNELS as u8);

    let pcm = decode_all_checked(&mut dec);
    let silent_rms = window_rms(&pcm, CHANNELS, 10_000, 4_000);
    assert!(silent_rms < 0.01, "AAC silent rms too high: {silent_rms}");
    for burst in BURSTS {
        // Allow small AAC-LC encoder priming delay (typically 1024 samples) when checking burst window.
        let rms = window_rms(&pcm, CHANNELS, burst.start, BURST_LEN + 1_536);
        assert!(
            rms > 0.08,
            "AAC burst at {} missing energy: {rms}",
            burst.start
        );
    }

    // Verify bounded accurate seek on ISO/MP4 AAC-LC.
    let mut seek_dec = BoundedDecoder::open(Cursor::new(m4a.clone()), opts).unwrap();
    for target_ms in [500i64, 1000, 100] {
        let target = at_ms(target_ms);
        let outcome = seek_dec.seek(target).unwrap();
        assert!(outcome.landed <= target);
        let delta = target
            .to_frames(SAMPLE_RATE, Rounding::Floor)
            .unwrap()
            .get()
            - outcome
                .landed
                .to_frames(SAMPLE_RATE, Rounding::Floor)
                .unwrap()
                .get();
        assert!(
            delta <= 4_800,
            "AAC seek delta {delta} frames exceeded 100 ms"
        );
        let block = seek_dec.decode_next().unwrap().unwrap();
        assert_eq!(block.start, outcome.landed);
    }

    // Patch AudioSpecificConfig inside esds from AAC-LC (object_type=2 -> 0x11 0x90)
    // to HE-AAC/SBR (object_type=5 -> 0x29 0x90) and verify rejection.
    let mut he_aac = m4a;
    let asc_pos = he_aac
        .windows(4)
        .position(|w| w == [0x05, 0x80, 0x80, 0x80] || w == [0x05, 0x02, 0x11, 0x90]);
    if let Some(idx) = asc_pos {
        if he_aac[idx + 1] == 0x02 {
            he_aac[idx + 2] = 0x29;
        } else {
            // Extended length descriptor: tag 0x05, 0x80 0x80 0x80 <len> <asc0> <asc1>
            he_aac[idx + 5] = (5 << 3) | (he_aac[idx + 5] & 0x07);
        }
    } else {
        // Fallback: locate standard 48 kHz stereo AAC-LC ASC bytes (0x11 0x90) after "esds".
        let esds = he_aac
            .windows(4)
            .position(|w| w == b"esds")
            .expect("pulse.m4a must contain esds");
        let rel = he_aac[esds..]
            .windows(2)
            .position(|w| w == [0x11, 0x90])
            .expect("pulse.m4a esds must contain 48kHz stereo AAC-LC ASC");
        he_aac[esds + rel] = 0x29; // object_type 5 (SBR / HE-AAC)
    }
    assert_eq!(
        probe_reader(&mut Cursor::new(he_aac), &OpenOptions::default()),
        Err(DecodeError::UnsupportedCodec)
    );
}
