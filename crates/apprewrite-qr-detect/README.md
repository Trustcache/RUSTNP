# apprewrite-qr-detect

QR **locator** used by the Android camera scanner, backed by the WeChat CV
models through the pure-Rust [`wxscan`] port of OpenCV contrib's
`wechat_qrcode`.

The scanner needs a bounding box, not decoded text:

```rust
let detection = detector.detect(frame)?;
let QrBox { x1, y1, x2, y2 } = detection.bounds;
```

- Coordinates are analysis-frame pixels, origin top-left, half-open.
- The frame may have padded rows: the detector rotates and compacts the Y plane
  before inference, and returns coordinates in the original frame.
- The crate must not decode the QR or log its contents. The payload is a
  credential-bearing attendance link and stays in `apprewrite-platform::scan`.

## Pipeline

`WeChatDetector` runs the two upstream networks embedded in `models/`:

| File | Role |
| --- | --- |
| `detect.onnx` | SSD network that locates candidate symbols |
| `sr.onnx` | Super-resolution network that sharpens small crops |

Both run through `wxscan`'s `tract` backend, so there is no OpenCV, TFLite or
C++ dependency in the Android build. Only geometry is returned: a decoded quad
is preferred, but a located-but-unreadable candidate is still reported (with
confidence `50`) because that is exactly the input the auto-zoom policy needs.

## Zoom and lens policy

`apprewrite-platform::qr_guide` consumes `Detection` and decides the bounded
zoom step and lens handover. This crate never touches the camera.

## Models

See `models/NOTICE` for provenance, checksums and licence.

[`wxscan`]: https://crates.io/crates/wxscan
