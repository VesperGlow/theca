# CuNNy2 for Luneri

Official models: https://github.com/funnyplanter/CuNNy
Pinned revision: 906031bb00c15dd6a6bbbaa21c0eb0b724ca8437 (latest master checked 2026-11-07).
Magpie calls this model family CuNNy2: https://github.com/Blinue/Magpie/tree/dev/src/Effects/CuNNy2

Balanced: CuNNy-fast-NVL, four passes. High quality: CuNNy-4x16-NVL,
six passes. Both are the official visual-novel models, without retraining or
changed weights. The latter predicts RGB residuals; fast predicts luma residuals.
Run `python3 convert.py` in this directory to reproduce fast.js and 4x16.js
from the adjacent official HLSL sources (only trailing comment whitespace is
normalized). Python 3 is the only tool needed. These readable modules are
loaded separately and can be replaced by
modified versions; no application rebuild or secret signing key is needed.

Revaro's WebGL2 port (2026-11-07) translates the convolutions, matrix ordering,
ReLU, clamp-edge addressing, RGBA8 UNORM intermediate quantization, bilinear
base and 2x pixel shuffle. Float32 replaces min16float. The last convolution
selects its shuffle lane per fragment. There is no substitute sharpening filter.
The application resizes the 2x result with separable Lanczos3 and skips inference
when no upscaling is required. It never cascades models.

Licensing: the repository declares LGPL v3 (COPYING.LESSER); the official HLSL
file headers declare GPL v3 or later (COPYING). Both notices are retained.
The generated modules retain the original GPLv3+ headers, so Revaro distributes
these modifications under GPLv3+ and includes corresponding source and this
reproduction script. The main Revaro application remains AGPLv3+, compatible
with GPLv3 through GPL section 13. Preserve these notices, both license texts,
and all corresponding source when redistributing the browser assets. Users
may modify and replace the modules, including for debugging those modifications.

Source files and generator are served next to these modules under
/galgame/upscale/cunny/. No model downloads, analytics or remote inference.
