# Test fixtures

- `sample.avif` - 640x480 AV1 test pattern. Regenerate with `scripts/make-fixtures.ps1` (needs ffmpeg).
- `sample.heic` - not committed. Drop any iPhone photo here under that name to enable the HEIC test
  (it also needs the HEIF Image Extensions installed from the Microsoft Store). Without it the test is skipped.

JPEG, PNG, WEBP, GIF, BMP and JXL images used by the decode tests are generated in-test into a temp directory.
