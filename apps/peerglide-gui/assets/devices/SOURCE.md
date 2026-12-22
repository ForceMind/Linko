# Linko device illustrations

Original transparent hardware illustrations generated for this project with the built-in image_gen tool. They contain no product logos, third-party operating-system wallpapers, live screen pixels or actual device-model claims. They are presentation assets only; names, status and permissions come from the application state.

Exact prompts and SHA256/dimensions are recorded in `docs/design/linko-v1/device-assets.json`. Original generated PNG bytes are preserved.

The workspace uses an additional original illustration, `peer-screen.png` (SHA256 `bfeeadba4e4737e55d741d1e50aeff205b5385d3d39f5898fec6ceb25ebf4363`). It was generated from the approved Linko workspace preview as a transparent, front-facing monitor with an apricot silk wallpaper. It represents the remote canvas role, independent of detected hardware. UI rendering uses the alpha bounds as texture coordinates to exclude transparent margins, then caches the upload per egui context. No image generation, network request or screen capture occurs at runtime.

Desktop v3 uses controls.png, an original generated illustration sheet (1254 × 1254, SHA256 d87e53750d45ecbc94a9abd9956b3763e532d999c1887543d49edbfdfff074af). It supplies the folder, clipboard, microphone, mouse, gear and illustrative landscape. No private window contents are embedded.
