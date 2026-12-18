// The SVG covers the central 400 x 300 of a 960 x 480 orthographic view.
// The eight seconds move only the camera; match time stays at the captured tick.
const $ = selector => document.querySelector(selector);
const all = selector => [...document.querySelectorAll(selector)];
const clamp = (value, min, max) => Math.min(max, Math.max(min, value));

const initial = [[62, 218], [92, 86], [253, 74], [317, 136], [171, 232]];
const duration = Number($('#scrub').max);
const last = initial.length - 1;
const interval = duration / last;
let points, controls, drag, frame, started;
let cubic = true;
let time = duration / 2;

// Equal-time cubic spline with zero velocity at both ends, like the position
// spline in sightline-core. Solve v[i-1] + 4v[i] + v[i+1] = 3(p[i+1]-p[i-1])
// for the interior tangents. Drawing and playback share the Bézier controls.
function tangents(values) {
  const velocity = values.map(() => 0);
  const weights = values.map(() => 0);
  for (let i = 1; i < last; i++) {
    weights[i] = 1 / (4 - weights[i - 1]);
    velocity[i] = (3 * (values[i + 1] - values[i - 1]) - velocity[i - 1]) * weights[i];
  }
  for (let i = last - 1; i > 0; i--) velocity[i] -= weights[i] * velocity[i + 1];
  return velocity;
}

function position(element, [x, y]) {
  element.style.left = `${x / 4}%`;
  element.style.top = `${y / 3}%`;
}

function drawPath() {
  const velocities = [0, 1].map(axis => tangents(points.map(point => point[axis])));
  const control = (i, sign) => points[i].map((v, axis) => v + sign * velocities[axis][i] / 3);
  controls = points.slice(1).map((end, i) => [control(i, 1), control(i + 1, -1), end]);
  const segments = controls.map(([a, b, end]) => cubic ? `C${a} ${b} ${end}` : `L${end}`);
  $('#curve').setAttribute('d', `M${points[0]} ${segments.join(' ')}`);
  handles.forEach((button, i) => position(button, points[i]));
  drawTime();
}

function at(seconds) {
  const i = Math.min(Math.floor(seconds / interval), last - 1);
  const t = seconds / interval - i;
  const u = 1 - t;
  const [a, b, end] = controls[i];
  return points[i].map((v, axis) => cubic
    ? u**3 * v + 3*u*u*t * a[axis] + 3*u*t*t * b[axis] + t**3 * end[axis]
    : u*v + t*end[axis]);
}

const viewer = $('.viewer');
const feed = $('#feed');
const monitor = $('.monitor');
const fov = $('#fov');
const clip = $('#feed video');
const canvas = $('#feed canvas');
let usingClip = true;
let clipFailed = false;
const renderView = window.cacheCamera?.(canvas, () => {
  if (!usingClip && frame == null) drawTime();
});

// The 60 fps clip was captured at the exact cubic positions and framing
// below. Never play it over an edit. Hand the clock back at the same time.
function matchesClip() {
  return !clipFailed && cubic && fov.value === fov.defaultValue &&
    points.every(([x, y], i) => x === initial[i][0] && y === initial[i][1]);
}
function useOrbit() {
  if (!usingClip) return;
  usingClip = false;
  clip.pause();
  started = performance.now() - time * 1000;
}
function fallbackToOrbit() {
  clipFailed = true;
  if (!usingClip) return;
  useOrbit();
  drawTime();
}
// With <source> children, a missing file can leave play() pending. Let the
// browser try the desktop rendition if the mobile one fails first.
clip.onerror = fallbackToOrbit;
clip.lastElementChild.onerror = fallbackToOrbit;
fov.oninput = () => {
  fov.nextElementSibling.value = `${fov.value}°`;
  useOrbit();
  drawTime();
};
function showCamera(enabled) {
  if (monitor.hidden === !enabled) return;
  monitor.hidden = !enabled;
  feed.hidden = !enabled;
  $('.lens-control').hidden = !enabled;
  $('.viewer img').hidden = enabled;
  $('.viewer-label').textContent = enabled ? 'Cache · Round 1 · A site' : 'Camera preview · Cache still';
}
const scrub = $('#scrub');
const diamonds = all('.rail i');
function drawTime() {
  const [x, y] = at(time);
  position($('#cursor'), [x, y]);
  const dx = x - 200, dy = y - 150;
  const angle = Math.atan2(dy, dx);
  $('#lens').setAttribute('transform', `translate(${x} ${y}) rotate(${180 + angle * 180 / Math.PI})`);
  if (usingClip) {
    if (clip.hidden) {
      clip.hidden = false;
      canvas.hidden = true;
    }
    showCamera(true);
  } else {
    drawOrbit(x, y, dx, dy);
  }
  scrub.value = time;
  $('.timeline').style.setProperty('--at', `${time / duration * 100}%`);
  $('#elapsed').textContent = `00:0${time.toFixed(2)}`;
  diamonds.forEach((diamond, i) => diamond.classList.toggle('past', time >= i * interval));
}

function drawOrbit(x, y, dx, dy) {
  // Undo the overview camera's 24° tilt and -15° rotation. Distance
  // changes the framing within the 110° source images, not the orbit radius.
  const groundY = dy / Math.cos(24 * Math.PI / 180);
  const turn = Math.atan2(groundY, dx) / (2 * Math.PI) + 15 / 360;
  const zoom = .42 + .58 * Math.min(1, Math.hypot(dx, groundY) / 210);
  const scale = zoom * Math.tan(fov.valueAsNumber * Math.PI / 360) / Math.tan(55 * Math.PI / 180);
  const ready = renderView?.(turn, scale, !viewer.hidden, frame != null);
  if (ready && canvas.hidden) {
    canvas.hidden = false;
    clip.hidden = true;
  }
  // Keep the previous frame visible while the requested angle decodes.
  showCamera(!!renderView);
  if (!renderView && !viewer.hidden) {
    const px = clamp((280 + x) / 960, .25, .75);
    const py = clamp((90 + y) / 480, .25, .75);
    $('.viewer img').style.transform = `translate(${-100 * px}%, ${-100 * py}%)`;
  }
}

function pause() {
  cancelAnimationFrame(frame);
  frame = null;
  clip.pause();
  $('#toggle use').setAttribute('href', '#play');
  $('#toggle').setAttribute('aria-label', 'Play path');
}
function play() {
  $('.map').classList.add('edited');
  if (time >= duration) time = 0;
  started = performance.now() - time * 1000;
  usingClip = matchesClip();
  if (usingClip) {
    clip.currentTime = time;
    clip.play().catch(error => {
      // Intentional pauses (including reparenting the feed) abort play().
      if (error.name === 'AbortError' || !usingClip || frame == null) return;
      fallbackToOrbit();
    });
  }
  $('#toggle use').setAttribute('href', '#pause');
  $('#toggle').setAttribute('aria-label', 'Pause path');
  function step(now) {
    const seconds = usingClip ? clip.currentTime : (now - started) / 1000;
    time = usingClip && clip.ended ? duration : clamp(seconds, 0, duration);
    if (time >= duration) pause();
    else frame = requestAnimationFrame(step);
    drawTime();
  }
  frame = requestAnimationFrame(step);
}
function seek(seconds) {
  pause();
  $('.map').classList.add('edited');
  time = clamp(seconds, 0, duration);
  // Seeking can temporarily drop readyState to HAVE_METADATA. Keep using
  // the video during a scrub instead of fetching sheets between seeks.
  if (matchesClip() && clip.readyState >= 1) {
    usingClip = true;
    clip.currentTime = time;
  } else {
    useOrbit();
  }
  drawTime();
}
$('#toggle').onclick = () => {
  if (frame == null) play();
  else {
    pause();
    drawTime();
  }
};
$('#previous').onclick = () => seek((Math.ceil(time / interval) - 1) * interval);
$('#next').onclick = () => seek((Math.floor(time / interval) + 1) * interval);
scrub.oninput = () => seek(scrub.valueAsNumber);

function moveKey(i, x, y) {
  useOrbit();
  points[i] = [clamp(x, 34, 366), clamp(y, 32, 268)];
  drawPath();
}
const arrows = { ArrowUp: [0,-1], ArrowDown: [0,1], ArrowLeft: [-1,0], ArrowRight: [1,0] };
const handles = initial.map((_, i) => {
  const button = document.createElement('button');
  button.className = 'handle';
  button.setAttribute('aria-label', `Keyframe ${i + 1}, ${i * interval} seconds`);
  button.setAttribute('aria-describedby', 'instructions');
  $('#handles').append(button);
  button.onpointerdown = event => {
    if (drag || event.button !== 0) return;
    seek(i * interval);
    const [x, y] = points[i];
    drag = { id: event.pointerId, x, y, startX: event.clientX, startY: event.clientY };
    button.setPointerCapture(event.pointerId);
  };
  button.onpointermove = event => {
    if (event.pointerId !== drag?.id) return;
    const rect = $('.route').getBoundingClientRect();
    moveKey(i, drag.x + (event.clientX - drag.startX) * 400 / rect.width,
      drag.y + (event.clientY - drag.startY) * 300 / rect.height);
  };
  button.onlostpointercapture = () => { drag = null; };
  button.onclick = () => seek(i * interval);
  button.onkeydown = event => {
    if (!Object.hasOwn(arrows, event.key)) return;
    event.preventDefault();
    seek(i * interval);
    const delta = event.shiftKey ? 12 : 3;
    const [dx, dy] = arrows[event.key];
    moveKey(i, points[i][0] + delta * dx, points[i][1] + delta * dy);
  };
  return button;
});

function select(buttons, index) {
  buttons.forEach((button, i) => button.setAttribute('aria-pressed', i === index));
}
const modes = all('.smoothing button');
function smooth(enabled) {
  cubic = enabled;
  if (!matchesClip()) useOrbit();
  select(modes, Number(enabled));
  drawPath();
}
modes.forEach((button, i) => { button.onclick = () => smooth(i === 1); });
function preview(open, fromStart = false) {
  const wasPlaying = frame != null;
  pause();
  viewer.hidden = !open;
  if (open) viewer.prepend(feed);
  else monitor.append(feed);
  $('.stage').inert = open;
  $('header').inert = open;
  if (fromStart) time = 0;
  drawTime();
  if (open) {
    $('.hero').scrollIntoView({ block: 'end', behavior: 'instant' });
    $('.back').focus({ preventScroll: true });
    if (fromStart || wasPlaying) play();
  } else {
    $('.preview').focus({ preventScroll: true });
  }
}
monitor.onclick = () => preview(true);
$('.preview').onclick = () => preview(true, true);
$('.back').onclick = () => preview(false);
document.addEventListener('keydown', event => {
  if (event.key === 'Escape' && !viewer.hidden) preview(false);
});
function resetPath() {
  if (!viewer.hidden) preview(false);
  pause();
  $('.map').classList.remove('edited');
  points = initial.slice();
  fov.value = fov.defaultValue;
  fov.nextElementSibling.value = `${fov.value}°`;
  time = duration / 2;
  usingClip = !clipFailed;
  if (usingClip && clip.readyState >= 1) clip.currentTime = time;
  smooth(true);
}
$('.reset').onclick = resetPath;
resetPath();

const steps = all('article button');
function showStep(index) {
  select(steps, index);
  all('.examples figure').forEach((figure, i) => { figure.hidden = index !== i; });
}
steps.forEach((button, i) => {
  button.onclick = () => {
    showStep(i);
    if (matchMedia('(max-width: 820px)').matches) {
      $('.examples').scrollIntoView({ block: 'nearest' });
    }
  };
});
showStep(0);

// Sightline's Clean, Frag clip and Game HUD presets, with POV overrides.
// The HUD is illustrative, not a screenshot of anyone's account or kill feed.
const presets = all('.presets button');
const gun = $('#gun');
const crosshair = $('#crosshair');
const radar = $('#show-radar');
function updateLayers() {
  $('.no-gun').hidden = gun.checked;
  $('#aim').toggleAttribute('hidden', !crosshair.checked);
  $('#radar').toggleAttribute('hidden', !radar.checked);
}
function setPreset(index) {
  select(presets, index);
  gun.checked = true;
  crosshair.checked = index !== 0;
  radar.checked = index === 2;
  $('#notice').toggleAttribute('hidden', index === 0);
  $('#score').toggleAttribute('hidden', index !== 2);
  updateLayers();
}
presets.forEach((button, i) => { button.onclick = () => setPreset(i); });
all('.layers input').forEach(input => { input.onchange = updateLayers; });
setPreset(2); // Start with the HUD visible so visitors can strip it back.

const split = $('#split');
split.oninput = () => {
  const percent = split.valueAsNumber;
  split.parentElement.style.setProperty('--split', `${percent}%`);
  split.setAttribute('aria-valuetext', `${percent}% Sightline, ${100 - percent}% CS2`);
};
split.oninput();

const skies = all('.skies button');
const sliders = all('.look input');
function setSky(index) {
  select(skies, index);
  all('.look img').forEach((image, i) => { image.hidden = index !== i; });
}
function grade() {
  const filter = sliders.map(slider => {
    slider.nextElementSibling.value = `${slider.value}%`;
    return `${slider.id}(${slider.value}%)`;
  }).join(' ');
  all('.look img').forEach(image => { image.style.filter = filter; });
}
skies.forEach((button, i) => { button.onclick = () => setSky(i); });
sliders.forEach(slider => { slider.oninput = grade; });
$('#clear-look').onclick = () => {
  sliders.forEach(slider => { slider.value = slider.defaultValue; });
  setSky(0);
  grade();
};
grade();

// Start the trailer where people can see it, not under the editor on page load.
// A manual pause sticks. Never restart audible playback on scroll.
const trailer = $('#trailer video');
const reducedMotion = matchMedia('(prefers-reduced-motion: reduce)');
let autoStart = !navigator.connection?.saveData;
trailer.onplay = () => { autoStart = false; };
function playTrailer() {
  trailer.play().catch(() => { /* Autoplay blocked: native controls still work. */ });
}
$('.trailer-link').onclick = event => {
  if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
  event.preventDefault();
  pause();
  autoStart = false;
  $('#trailer').scrollIntoView({ block: 'center', behavior: 'instant' });
  trailer.focus({ preventScroll: true });
  trailer.currentTime = 0;
  trailer.muted = false;
  playTrailer();
};
if ('IntersectionObserver' in window) {
  new IntersectionObserver(([entry]) => {
    if (!entry.isIntersecting) {
      if (document.fullscreenElement || document.pictureInPictureElement === trailer) return;
      if (!trailer.paused) {
        autoStart = trailer.muted;
        trailer.pause();
      }
    } else if (entry.intersectionRatio >= .35 && autoStart && trailer.muted && !reducedMotion.matches) {
      autoStart = false;
      playTrailer();
    }
  }, { threshold: [0, .35] }).observe(trailer);
}
document.body.classList.add('ready');
