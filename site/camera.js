// Interactive orbit, used only when the edit differs from the recorded path or
// the browser cannot play it. Each tile is a Sightline render of the same tick.
function cacheCamera(canvas, repaint) {
  const ctx = canvas.getContext('2d', { alpha: false });
  if (!ctx) return null;
  const count = 144;
  const phone = matchMedia('(max-width: 600px)');
  const wrap = i => (i + count) % count;

  // Decode off the animation callback. Only retain the current sheet and its
  // neighbours, and don't repaint if a slow request belongs to an old angle.
  function sheets(prefix, size, cols) {
    const cache = new Map();
    function load(id) {
      if (cache.has(id)) return;
      const image = new Image();
      image.decoding = 'async';
      cache.set(id, image);
      image.src = `img/cache/${prefix}-${id}.webp`;
      image.decode().then(() => {
        if (cache.get(id) !== image) return;
        image.ready = true;
        repaint();
      }).catch(() => { /* Keep the last frame or the lower-resolution view. */ });
    }
    function prepare(i) {
      const current = Math.floor(i / size);
      const before = Math.floor(wrap(i - size) / size);
      const after = Math.floor(wrap(i + size) / size);
      for (const id of cache.keys()) {
        if (id !== current && id !== before && id !== after) cache.delete(id);
      }
      load(current);
      load(i % size < size / 2 ? before : after);
    }
    function tile(i) {
      const image = cache.get(Math.floor(i / size));
      return image?.ready ? { image, cols, slot: i % size } : null;
    }
    return { prepare, tile, clear: () => cache.clear() };
  }
  const small = sheets('monitor', 24, 6);
  const full = sheets('camera', 4, 2);

  function paint({ image, cols, slot }, scale, alpha) {
    const w = image.naturalWidth / cols;
    const h = w * 9 / 16;
    const x = (slot % cols + (1 - scale) / 2) * w;
    const y = (Math.floor(slot / cols) + (1 - scale) / 2) * h;
    ctx.globalAlpha = alpha;
    ctx.drawImage(image, x, y, w * scale, h * scale, 0, 0, canvas.width, canvas.height);
  }

  return (position, scale, large, moving) => {
    // Blend for motion, but settle on one sharp exposure when paused.
    const turn = position * count;
    const exact = moving ? turn : Math.round(turn);
    const i = wrap(Math.floor(exact));
    const next = wrap(i + 1);
    const mix = exact - Math.floor(exact);
    small.prepare(i);
    if (large) full.prepare(i);
    else full.clear();
    const a = full.tile(i) || small.tile(i);
    const b = mix && (full.tile(next) || small.tile(next));
    if (!a && !b) return false;
    // Keep the high-resolution crop, but composite fewer pixels on phones.
    const width = large ? (phone.matches ? 960 : 1600) : 576;
    if (canvas.width !== width) {
      canvas.width = width;
      canvas.height = width * 9 / 16;
    }
    paint(a || b, scale, 1);
    if (a && b) paint(b, scale, mix);
    return true;
  };
}
