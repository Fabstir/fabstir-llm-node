// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! NV1 pure core (plan D3, D4, D6, D11, D14, D16): settings, intake,
//! markers, keys and proof bytes. Test images are generated in code.

use base64::Engine as _;
use fabstir_llm_node::api::image_input::{
    refusal_from_intake, ImageRefusal, IMAGE_INPUT_FAILED, IMAGE_INPUT_TOO_MANY,
    IMAGE_INPUT_UNAVAILABLE,
};
use fabstir_llm_node::api::native_vision::{
    count_markers, image_key, media_marker, part_adds_bos, prepare_image, prepare_images,
    proof_bytes, render_user_content, split_at_markers, strip_long_attachment_markers,
    strip_media_marker, strip_plain_attachment_markers, IntakeError, IntakeLimits, PromptPart,
    PROOF_IMAGE_PLACEHOLDER,
};
use fabstir_llm_node::inference::llama_settings::{
    verify_mmproj_sha256, LlamaTuning, VisionSettings,
};
use image::{DynamicImage, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Cursor;

// ---- helpers ----

fn tuning(pairs: &[(&str, &str)]) -> anyhow::Result<LlamaTuning> {
    let m: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    LlamaTuning::from_lookup(|k| m.get(k).cloned())
}

const SHA_A: &str = "00112233445566778899aabbccddeeff00112233445566778899AABBCCDDEEFF";

fn limits() -> IntakeLimits {
    IntakeLimits::from_settings(&VisionSettings::default())
}

fn encode(img: &DynamicImage, format: ImageFormat) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, format).unwrap();
    out.into_inner()
}

fn entry(bytes: &[u8], format: &str) -> Value {
    json!({ "data": base64::engine::general_purpose::STANDARD.encode(bytes), "format": format })
}

/// A small RGB picture with distinct pixels.
fn pattern(w: u32, h: u32) -> RgbImage {
    RgbImage::from_fn(w, h, |x, y| {
        Rgb([
            (x * 37 % 256) as u8,
            (y * 59 % 256) as u8,
            ((x + y) * 13 % 256) as u8,
        ])
    })
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut c = Vec::new();
    c.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let mut body = kind.to_vec();
    body.extend_from_slice(data);
    c.extend_from_slice(&body);
    c.extend_from_slice(&crc32(&body).to_be_bytes());
    c
}

/// A PNG whose header claims `w x h` RGB8, followed by an IDAT of junk.
fn png_header_only(w: u32, h: u32) -> Vec<u8> {
    let mut p = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    p.extend(png_chunk(b"IHDR", &ihdr));
    p.extend(png_chunk(b"IDAT", b"not a zlib stream at all"));
    p.extend(png_chunk(b"IEND", b""));
    p
}

/// An APP1 Exif segment carrying only Orientation = `o` (big-endian TIFF).
fn exif_app1(o: u16) -> Vec<u8> {
    let mut tiff = b"MM\x00\x2a\x00\x00\x00\x08".to_vec();
    tiff.extend_from_slice(&1u16.to_be_bytes()); // one entry
    tiff.extend_from_slice(&0x0112u16.to_be_bytes()); // Orientation
    tiff.extend_from_slice(&3u16.to_be_bytes()); // SHORT
    tiff.extend_from_slice(&1u32.to_be_bytes()); // count
    tiff.extend_from_slice(&o.to_be_bytes());
    tiff.extend_from_slice(&[0, 0]); // pad the value to 4 bytes
    tiff.extend_from_slice(&0u32.to_be_bytes()); // no next IFD
    let mut payload = b"Exif\x00\x00".to_vec();
    payload.extend(tiff);
    let mut seg = vec![0xFF, 0xE1];
    seg.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
    seg.extend(payload);
    seg
}

// ---- settings ----

#[test]
fn settings_parse_and_refuse_nonsense() {
    // unset and empty = off with the defaults
    let off = tuning(&[]).unwrap().vision;
    assert_eq!(off, VisionSettings::default());
    assert!(!off.enabled());
    assert!(off.gpu);
    assert_eq!(off.image_max_tokens, 2048);
    assert_eq!(off.image_min_tokens, 1024);
    assert_eq!(off.session_max_bytes, 128 * 1024 * 1024);
    assert_eq!(off.host_max_bytes, 1024 * 1024 * 1024);
    assert_eq!(off.message_max_bytes, 40_000_000);
    assert_eq!(off.max_pixels(), 2048 * 1024);
    let empty = tuning(&[
        ("LLAMA_MMPROJ_PATH", " "),
        ("LLAMA_MMPROJ_SHA256", ""),
        ("LLAMA_MMPROJ_GPU", ""),
        ("LLAMA_IMAGE_MAX_TOKENS", ""),
        ("LLAMA_IMAGE_MIN_TOKENS", ""),
        ("LLAMA_IMAGE_SESSION_MAX_BYTES", ""),
        ("LLAMA_IMAGE_HOST_MAX_BYTES", ""),
        ("LLAMA_IMAGE_MESSAGE_MAX_BYTES", ""),
    ])
    .unwrap();
    assert_eq!(empty.vision, VisionSettings::default());

    // a full, valid set
    let on = tuning(&[
        ("LLAMA_MMPROJ_PATH", "/models/mmproj-F16.gguf"),
        ("LLAMA_MMPROJ_SHA256", SHA_A),
        ("LLAMA_MMPROJ_GPU", "FALSE"),
        ("LLAMA_IMAGE_MAX_TOKENS", "4096"),
        ("LLAMA_IMAGE_SESSION_MAX_BYTES", "1000"),
        ("LLAMA_IMAGE_HOST_MAX_BYTES", "1000"),
        ("LLAMA_IMAGE_MESSAGE_MAX_BYTES", "500"),
    ])
    .unwrap()
    .vision;
    assert!(on.enabled());
    assert_eq!(
        on.mmproj_path.as_deref(),
        Some(std::path::Path::new("/models/mmproj-F16.gguf"))
    );
    assert_eq!(
        on.mmproj_sha256.unwrap().to_vec(),
        hex::decode(SHA_A.to_lowercase()).unwrap()
    );
    assert!(!on.gpu);
    assert_eq!(on.image_max_tokens, 4096);
    assert_eq!(on.image_min_tokens, 1024, "unset min = min(1024, max)");
    assert_eq!(on.max_pixels(), 4096 * 1024);
    assert_eq!(
        (
            on.session_max_bytes,
            on.host_max_bytes,
            on.message_max_bytes
        ),
        (1000, 1000, 500)
    );
    // unset min under a small max follows the max
    let small = tuning(&[("LLAMA_IMAGE_MAX_TOKENS", "512")]).unwrap().vision;
    assert_eq!((small.image_min_tokens, small.image_max_tokens), (512, 512));
    let set_min = tuning(&[("LLAMA_IMAGE_MIN_TOKENS", "64")]).unwrap().vision;
    assert_eq!(set_min.image_min_tokens, 64);

    // nonsense refuses the start, never read as off or default
    let bad: &[&[(&str, &str)]] = &[
        &[("LLAMA_MMPROJ_PATH", "/m.gguf")], // hash missing
        &[
            ("LLAMA_MMPROJ_PATH", "/m.gguf"),
            ("LLAMA_MMPROJ_SHA256", "abc"),
        ],
        &[("LLAMA_MMPROJ_SHA256", &"g".repeat(64))],
        &[("LLAMA_MMPROJ_SHA256", &"a".repeat(63))],
        &[("LLAMA_MMPROJ_GPU", "yes")],
        &[("LLAMA_MMPROJ_GPU", "1")],
        &[("LLAMA_IMAGE_MAX_TOKENS", "7")],
        &[("LLAMA_IMAGE_MAX_TOKENS", "4097")],
        &[("LLAMA_IMAGE_MAX_TOKENS", "lots")],
        &[("LLAMA_IMAGE_MIN_TOKENS", "0")],
        &[("LLAMA_IMAGE_MIN_TOKENS", "5000")],
        &[("LLAMA_IMAGE_MIN_TOKENS", "2049")], // above the default max
        &[
            ("LLAMA_IMAGE_MIN_TOKENS", "600"),
            ("LLAMA_IMAGE_MAX_TOKENS", "512"),
        ],
        &[("LLAMA_IMAGE_SESSION_MAX_BYTES", "0")],
        &[("LLAMA_IMAGE_SESSION_MAX_BYTES", "-5")],
        &[("LLAMA_IMAGE_HOST_MAX_BYTES", "0")],
        &[("LLAMA_IMAGE_MESSAGE_MAX_BYTES", "0")],
        &[("LLAMA_IMAGE_MESSAGE_MAX_BYTES", "40MB")],
        &[
            ("LLAMA_IMAGE_SESSION_MAX_BYTES", "2000"),
            ("LLAMA_IMAGE_HOST_MAX_BYTES", "1000"),
        ],
    ];
    for pairs in bad {
        assert!(tuning(pairs).is_err(), "must refuse the start: {pairs:?}");
    }
}

#[test]
fn sha_mismatch_refuses_start() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("temp/nv1/builder-a");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("sha_test_mmproj.bin");
    let body: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&path, &body).unwrap();
    let right: [u8; 32] = Sha256::digest(&body).into();
    let mut wrong = right;
    wrong[31] ^= 1;

    let ok = verify_mmproj_sha256(&path, &right);
    let err = verify_mmproj_sha256(&path, &wrong);
    let missing = verify_mmproj_sha256(&dir.join("no_such_file.gguf"), &right);
    std::fs::remove_file(&path).unwrap();

    ok.unwrap();
    let msg = err.expect_err("a mismatch refuses the start").to_string();
    assert!(msg.contains(&path.display().to_string()), "{msg}");
    assert!(msg.contains(&hex::encode(right)), "{msg}");
    assert!(msg.contains(&hex::encode(wrong)), "{msg}");
    assert!(missing.is_err(), "a missing file refuses, never panics");
}

// ---- intake ----

#[test]
fn intake_detects_format_from_bytes_not_from_the_field() {
    let img = DynamicImage::ImageRgb8(pattern(6, 4));
    let png = encode(&img, ImageFormat::Png);
    let p = prepare_image(&entry(&png, "jpeg"), &limits()).expect("a PNG labelled jpeg decodes");
    assert_eq!((p.nx, p.ny), (6, 4));
    assert_eq!(
        &p.rgb[..],
        img.to_rgb8().as_raw().as_slice(),
        "lossless PNG pixels"
    );

    let bmp = encode(&img, ImageFormat::Bmp);
    assert_eq!(
        prepare_image(&entry(&bmp, "png"), &limits()).unwrap_err(),
        IntakeError::UnsupportedFormat
    );
    // every allowed format by its bytes, whatever the label
    for f in [ImageFormat::Jpeg, ImageFormat::WebP, ImageFormat::Gif] {
        let b = encode(&img, f);
        let p = prepare_image(&entry(&b, "png"), &limits()).unwrap();
        assert_eq!((p.nx, p.ny), (6, 4), "{f:?}");
    }
    assert_eq!(
        prepare_image(
            &json!({"data": "!!not base64!!", "format": "png"}),
            &limits()
        )
        .unwrap_err(),
        IntakeError::NotBase64
    );
    assert_eq!(
        prepare_image(&json!({"format": "png"}), &limits()).unwrap_err(),
        IntakeError::NotBase64
    );
    // without padding is accepted too
    let unpadded = base64::engine::general_purpose::STANDARD_NO_PAD.encode(&png);
    assert!(prepare_image(&json!({ "data": unpadded }), &limits()).is_ok());
}

#[test]
fn oversized_dimensions_are_refused_before_decoding() {
    let r = prepare_image(&entry(&png_header_only(20_000, 20_000), "png"), &limits());
    assert_eq!(
        r.unwrap_err(),
        IntakeError::TooLarge {
            width: 20_000,
            height: 20_000
        }
    );
    // within the side limit but over the pixel limit
    let r = prepare_image(&entry(&png_header_only(16_000, 4_000), "png"), &limits());
    assert_eq!(
        r.unwrap_err(),
        IntakeError::TooLarge {
            width: 16_000,
            height: 4_000
        }
    );
    // the same junk at a fine size is a decode failure (the junk is reached)
    let r = prepare_image(&entry(&png_header_only(100, 100), "png"), &limits());
    assert_eq!(r.unwrap_err(), IntakeError::Decode);
}

#[test]
fn unreadable_bytes_refuse_the_whole_message() {
    let good = entry(
        &encode(&DynamicImage::ImageRgb8(pattern(4, 4)), ImageFormat::Png),
        "png",
    );
    let garbage = entry(b"\x89PNG\r\n\x1a\nthis is not a png", "png");
    assert!(prepare_images(&[good.clone()], &limits()).is_ok());
    let r = prepare_images(&[good.clone(), garbage.clone()], &limits());
    assert!(r.is_err(), "one unreadable image refuses the message");
    let r = prepare_images(&[garbage, good], &limits());
    assert!(r.is_err());
    let refusal = refusal_from_intake(r.unwrap_err(), 2);
    assert_eq!(
        refusal,
        ImageRefusal::Failed {
            unread: 1,
            images: 2
        }
    );
    assert_eq!(refusal.code(), IMAGE_INPUT_FAILED);
}

#[test]
fn exif_orientation_and_alpha_are_applied() {
    // 8 wide, 4 tall JPEG, EXIF orientation 6 (rotate 90 CW): 4 wide, 8 tall
    let jpeg = encode(&DynamicImage::ImageRgb8(pattern(8, 4)), ImageFormat::Jpeg);
    assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
    let mut with_exif = jpeg[..2].to_vec();
    with_exif.extend(exif_app1(6));
    with_exif.extend_from_slice(&jpeg[2..]);
    let p = prepare_image(&entry(&with_exif, "jpeg"), &limits()).unwrap();
    assert_eq!((p.nx, p.ny), (4, 8), "orientation 6 swaps the sides");
    let plain = prepare_image(&entry(&jpeg, "jpeg"), &limits()).unwrap();
    assert_eq!((plain.nx, plain.ny), (8, 4));

    // transparent pixels come out white, opaque ones unchanged, half blends
    let mut rgba = RgbaImage::new(3, 1);
    rgba.put_pixel(0, 0, Rgba([0, 0, 0, 0]));
    rgba.put_pixel(1, 0, Rgba([10, 20, 30, 255]));
    rgba.put_pixel(2, 0, Rgba([0, 0, 0, 128]));
    let png = encode(&DynamicImage::ImageRgba8(rgba), ImageFormat::Png);
    let p = prepare_image(&entry(&png, "png"), &limits()).unwrap();
    assert_eq!(
        &p.rgb[0..3],
        &[255, 255, 255],
        "transparent is white, not black"
    );
    assert_eq!(&p.rgb[3..6], &[10, 20, 30]);
    assert_eq!(&p.rgb[6..9], &[127, 127, 127]);
    assert_eq!(p.rgb.len(), 9);
}

#[test]
fn intake_downscales_to_the_token_cap() {
    let img = DynamicImage::ImageRgb8(RgbImage::from_pixel(4000, 3000, Rgb([40, 80, 120])));
    let png = encode(&img, ImageFormat::Png);
    let mut l = limits();
    l.max_tokens = 8;
    l.min_tokens = 8;
    l.max_pixels_out = 8 * 1024;
    let p = prepare_image(&entry(&png, "png"), &l).unwrap();
    assert!(
        u64::from(p.nx) * u64::from(p.ny) <= 8192,
        "{}x{}",
        p.nx,
        p.ny
    );
    assert_eq!(p.rgb.len(), p.nx as usize * p.ny as usize * 3);
    // aspect kept (4:3) within a pixel
    assert!((f64::from(p.nx) / f64::from(p.ny) - 4.0 / 3.0).abs() < 0.05);
    assert!(p.nx >= 100 && p.ny >= 75, "not shrunk far below the cap");
    // a small image is never upscaled
    let small = encode(&DynamicImage::ImageRgb8(pattern(10, 7)), ImageFormat::Png);
    let s = prepare_image(&entry(&small, "png"), &l).unwrap();
    assert_eq!((s.nx, s.ny), (10, 7));
}

#[test]
fn a_fifty_megapixel_photo_is_accepted_and_downscaled() {
    // 8,000 x 6,000 = 48 MP (the old limit was 25 MP), a real decode.
    let img = DynamicImage::ImageRgb8(RgbImage::from_pixel(8000, 6000, Rgb([200, 100, 50])));
    let png = encode(&img, ImageFormat::Png);
    drop(img);
    let l = limits();
    let p = prepare_image(&entry(&png, "png"), &l).expect("48 MP is accepted");
    assert!(u64::from(p.nx) * u64::from(p.ny) <= l.max_pixels_out);
    assert!(u64::from(p.nx) * u64::from(p.ny) > l.max_pixels_out * 9 / 10);
    assert_eq!(&p.rgb[..3], &[200, 100, 50]);
    // exactly at the 50,000,000 limit by header: not refused as too large
    let r = prepare_image(&entry(&png_header_only(10_000, 5_000), "png"), &l);
    assert_eq!(
        r.unwrap_err(),
        IntakeError::Decode,
        "the limit admits 50 MP"
    );
}

#[test]
fn held_image_is_the_downscaled_rgb_and_the_proof_digest_is_of_the_original() {
    let small = pattern(5, 3);
    let png = encode(&DynamicImage::ImageRgb8(small.clone()), ImageFormat::Png);
    let l = limits();
    let p = prepare_image(&entry(&png, "png"), &l).unwrap();
    let original: [u8; 32] = Sha256::digest(&png).into();
    let of_rgb: [u8; 32] = Sha256::digest(&p.rgb[..]).into();
    assert_eq!(
        *p.original_sha256, original,
        "digest of the bytes the client sent"
    );
    assert_ne!(*p.original_sha256, of_rgb);
    assert_eq!(&p.rgb[..], small.as_raw().as_slice());
    assert_eq!(*p.key, image_key(&p.rgb, 5, 3, l.min_tokens, l.max_tokens));
    // Debug shows the size only
    let d = format!("{p:?}");
    assert!(d.contains("5x3"), "{d}");
    assert!(!d.contains(&hex::encode(original)) && d.len() < 40, "{d}");

    // a downscaled one holds the downscaled pixels
    let big = encode(
        &DynamicImage::ImageRgb8(RgbImage::from_pixel(200, 100, Rgb([1, 2, 3]))),
        ImageFormat::Png,
    );
    let mut l2 = l.clone();
    l2.max_pixels_out = 2000;
    let p = prepare_image(&entry(&big, "png"), &l2).unwrap();
    assert!(u64::from(p.nx) * u64::from(p.ny) <= 2000);
    assert_eq!(p.rgb.len(), p.nx as usize * p.ny as usize * 3);
    assert_eq!(*p.original_sha256, <[u8; 32]>::from(Sha256::digest(&big)));
}

#[test]
fn prepare_images_checks_the_total_before_decoding() {
    // garbage bytes: any pixel work would fail as UnsupportedFormat first
    let junk = vec![7u8; 600];
    let entries = vec![entry(&junk, "png"), entry(&junk, "png")];
    let mut l = limits();
    l.max_decoded_bytes = 1000;
    assert_eq!(
        prepare_images(&entries, &l).unwrap_err(),
        IntakeError::MessageTooLarge {
            bytes: 1200,
            max: 1000
        }
    );
    let refusal = refusal_from_intake(
        IntakeError::MessageTooLarge {
            bytes: 1200,
            max: 1000,
        },
        2,
    );
    assert_eq!(
        refusal,
        ImageRefusal::TooLargeTotal {
            bytes: 1200,
            max: 1000
        }
    );
    assert_eq!(refusal.code(), IMAGE_INPUT_TOO_MANY);
    // at the limit: the check passes and pixel work runs
    l.max_decoded_bytes = 1200;
    assert_eq!(
        prepare_images(&entries, &l).unwrap_err(),
        IntakeError::UnsupportedFormat
    );
    // unpadded lengths count exactly too
    let odd = vec![1u8; 601];
    let unpadded = base64::engine::general_purpose::STANDARD_NO_PAD.encode(&odd);
    l.max_decoded_bytes = 600;
    assert_eq!(
        prepare_images(&[json!({ "data": unpadded })], &l).unwrap_err(),
        IntakeError::MessageTooLarge {
            bytes: 601,
            max: 600
        }
    );
}

// ---- markers and text ----

#[test]
fn marker_is_random_per_process_and_stripped_from_text() {
    let m = media_marker();
    assert_eq!(m, media_marker(), "one marker per process");
    let hexpart = m
        .strip_prefix("<__fabstir_media_")
        .and_then(|r| r.strip_suffix("__>"))
        .expect("marker shape");
    assert_eq!(hexpart.len(), 32);
    assert!(hexpart
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));

    // another process draws another marker
    if std::env::var("NV1_PRINT_MARKER").is_ok() {
        return;
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "nv1::pure::print_marker",
            "--ignored",
            "--nocapture",
        ])
        .env("NV1_PRINT_MARKER", "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let other = stdout
        .lines()
        .find_map(|l| l.strip_prefix("MARKER="))
        .expect("child printed its marker");
    assert!(other.starts_with("<__fabstir_media_"));
    assert_ne!(other, m, "the marker is drawn per process");

    // stripped from text, wherever it is
    let typed = format!("a{m}b{m}{m}c");
    assert_eq!(strip_media_marker(&typed), "abc");
    assert_eq!(render_user_content(0, &typed), "abc");
    assert_eq!(count_markers(&render_user_content(1, &typed), m), 1);
}

/// Child half of the test above: prints this process's marker.
#[test]
#[ignore]
fn print_marker() {
    if std::env::var("NV1_PRINT_MARKER").is_ok() {
        println!("MARKER={}", media_marker());
    }
}

#[test]
fn render_puts_images_before_the_text_in_order() {
    let m = media_marker();
    assert_eq!(
        render_user_content(2, "what is this?"),
        format!("{m}{m}what is this?")
    );
    assert_eq!(render_user_content(0, "plain"), "plain");
    assert_eq!(render_user_content(1, ""), m);
    let parts = split_at_markers(&render_user_content(3, "q"), m);
    assert_eq!(
        parts,
        vec![
            PromptPart::Image(0),
            PromptPart::Image(1),
            PromptPart::Image(2),
            PromptPart::Text("q".into())
        ]
    );
}

#[test]
fn split_at_markers_gives_text_and_image_parts_in_order() {
    let m = "<M>";
    let prompt =
        "<|im_start|>user\n<M><M>first<|im_end|>\n<|im_start|>user\n<M>second<|im_end|><M>";
    assert_eq!(count_markers(prompt, m), 4);
    assert_eq!(
        split_at_markers(prompt, m),
        vec![
            PromptPart::Text("<|im_start|>user\n".into()),
            PromptPart::Image(0),
            PromptPart::Image(1),
            PromptPart::Text("first<|im_end|>\n<|im_start|>user\n".into()),
            PromptPart::Image(2),
            PromptPart::Text("second<|im_end|>".into()),
            PromptPart::Image(3),
        ]
    );
}

#[test]
fn a_prompt_without_images_is_one_text_part() {
    let p = "<|im_start|>system\nYou are helpful.<|im_end|>\n<|im_start|>user\nhi<|im_end|>\n";
    assert_eq!(
        split_at_markers(p, media_marker()),
        vec![PromptPart::Text(p.into())]
    );
    assert_eq!(count_markers(p, media_marker()), 0);
}

#[test]
fn empty_text_parts_are_skipped_and_only_the_first_part_may_take_bos() {
    let m = "<M>";
    let parts = split_at_markers("<M><M>", m);
    assert_eq!(parts, vec![PromptPart::Image(0), PromptPart::Image(1)]);
    assert!(split_at_markers("", m).is_empty());
    let parts = split_at_markers("a<M>b", m);
    let bos: Vec<bool> = parts
        .iter()
        .enumerate()
        .map(|(i, p)| part_adds_bos(i, p))
        .collect();
    assert_eq!(bos, vec![true, false, false]);
    let parts = split_at_markers("<M>b", m);
    let bos: Vec<bool> = parts
        .iter()
        .enumerate()
        .map(|(i, p)| part_adds_bos(i, p))
        .collect();
    assert_eq!(bos, vec![false, false], "an image first: no part takes BOS");
}

#[test]
fn prompt_keys_distinguish_images_and_bounds() {
    let a = vec![1u8, 2, 3, 4, 5, 6];
    let mut b = a.clone();
    b[5] = 7;
    let k = image_key(&a, 2, 1, 1024, 2048);
    assert_eq!(k, image_key(&a, 2, 1, 1024, 2048), "deterministic");
    assert_ne!(k, image_key(&b, 2, 1, 1024, 2048), "different pixels");
    assert_ne!(
        k,
        image_key(&a, 1, 2, 1024, 2048),
        "same bytes, other shape"
    );
    assert_ne!(k, image_key(&a, 2, 1, 512, 2048), "other min");
    assert_ne!(k, image_key(&a, 2, 1, 1024, 4096), "other max");
    // the exact construction
    let mut h = Sha256::new();
    h.update(b"fabstir-image-key-v1");
    for n in [2u32, 1, 1024, 2048] {
        h.update(n.to_be_bytes());
    }
    h.update(&a);
    assert_eq!(k, <[u8; 32]>::from(h.finalize()));
}

#[test]
fn long_form_strip_removes_only_the_long_form() {
    let t = "see [Attached image: a.png (the image is not available in this session)] and [Attached image: b.png]";
    assert_eq!(
        strip_long_attachment_markers(t),
        "see  and [Attached image: b.png]"
    );
    assert_eq!(strip_long_attachment_markers("no markers"), "no markers");
}

#[test]
fn the_not_available_form_is_kept_and_the_plain_form_stripped() {
    let long = "[Attached image: photo.png (the image is not available in this session)]";
    let t = format!("[Attached image: shot.png]\n{long}\nwhat changed?");
    assert_eq!(
        strip_plain_attachment_markers(&t),
        format!("{long}\nwhat changed?")
    );
}

#[test]
fn ui_markers_are_stripped_on_the_native_path() {
    let t = "<<ATTACHMENTS>>\nshot.png 120 KB\n<</ATTACHMENTS>>\n\n\n\n<<DISPLAY>>Read this<</DISPLAY>>\n[Attached image: shot.png]\n[Attached image: two.jpg]";
    let s = strip_plain_attachment_markers(t);
    assert_eq!(s, "Read this");
    assert!(!s.contains("shot.png") && !s.contains("ATTACHMENTS") && !s.contains("DISPLAY"));
}

// ---- proof bytes ----

#[test]
fn proof_bytes_without_images_are_the_prompt_alone() {
    let p = "<|im_start|>user\nhello<|im_end|>";
    assert_eq!(proof_bytes(p, media_marker(), &[]), p.as_bytes());
}

#[test]
fn proof_bytes_with_images_use_the_placeholder_and_a_length_prefixed_block() {
    let m = media_marker();
    let prompt = format!("u:{m}{m}look");
    let d1 = [1u8; 32];
    let d2 = [2u8; 32];
    let got = proof_bytes(&prompt, m, &[d1, d2]);

    let text = format!("u:{PROOF_IMAGE_PLACEHOLDER}{PROOF_IMAGE_PLACEHOLDER}look");
    let mut want = b"fabstir-prompt-images-v1".to_vec();
    want.extend_from_slice(&(text.len() as u64).to_be_bytes());
    want.extend_from_slice(text.as_bytes());
    want.extend_from_slice(&2u32.to_be_bytes());
    want.extend_from_slice(&d1);
    want.extend_from_slice(&d2);
    assert_eq!(got, want);

    let as_text = String::from_utf8_lossy(&got);
    assert!(!as_text.contains(m), "the random marker is never committed");
    assert_ne!(got, proof_bytes(&prompt, m, &[d2, d1]), "order is bound");
    assert_ne!(got, proof_bytes(&prompt, m, &[d1]), "every digest is bound");
}

// ---- refusals ----

#[test]
fn refusal_messages_carry_no_user_content() {
    let all = [
        ImageRefusal::TooLargeTotal {
            bytes: 41_234_567,
            max: 40_000_000,
        },
        ImageRefusal::SessionFull,
        ImageRefusal::HostFull,
        ImageRefusal::NeedsEncryption { images: 2 },
        ImageRefusal::NotForAdapter { images: 2 },
        ImageRefusal::NotForModel { images: 2 },
    ];
    let codes: Vec<&str> = all.iter().map(|r| r.code()).collect();
    assert_eq!(
        codes,
        vec![
            IMAGE_INPUT_TOO_MANY,
            IMAGE_INPUT_TOO_MANY,
            IMAGE_INPUT_TOO_MANY,
            IMAGE_INPUT_UNAVAILABLE,
            IMAGE_INPUT_UNAVAILABLE,
            IMAGE_INPUT_UNAVAILABLE
        ]
    );
    let total = all[0].message();
    assert!(
        total.contains("41.2 MB") && total.contains("40.0 MB"),
        "{total}"
    );
    for r in &all {
        let msg = r.message();
        assert!(msg.contains("Nothing was billed"), "{msg}");
        for leak in ["png", "jpeg", "jpg", "webp", "gif", ".", "data:", "base64"] {
            let without_numbers = msg.replace("41.2", "").replace("40.0", "");
            if leak == "." {
                // only sentence ends: no file names like a.png
                assert!(
                    !without_numbers
                        .split_whitespace()
                        .any(|w| w.trim_end_matches('.').contains('.')),
                    "{msg}"
                );
            } else {
                assert!(!msg.to_lowercase().contains(leak), "{leak} in {msg}");
            }
        }
        let frame = r.error_frame(Some("s1"), Some(&json!(7)));
        assert_eq!(frame["code"], r.code());
    }
    // intake errors map to the generic unreadable refusal, no detail of the image
    for e in [
        IntakeError::NotBase64,
        IntakeError::UnsupportedFormat,
        IntakeError::TooLarge {
            width: 20_000,
            height: 20_000,
        },
        IntakeError::Decode,
    ] {
        let r = refusal_from_intake(e, 3);
        assert_eq!(
            r,
            ImageRefusal::Failed {
                unread: 1,
                images: 3
            }
        );
        assert!(!r.message().contains("20000") && !r.message().contains("20,000"));
    }
}
