import { environment } from './environment.js';
import { clipPlanes, flatSurfaceNear, viewDepthInterval } from './camera_clipping.mjs';
import * as THREE from 'three';
import { OrbitControls } from 'three/addons/controls/OrbitControls.js';
import { GLTFLoader } from 'three/addons/loaders/GLTFLoader.js';

const host = document.getElementById('canvas');
const sceneStatus = document.getElementById('scene-status');
const hint = document.getElementById('hint');
const emptyTitle = document.getElementById('empty-title');
const emptyDescription = document.getElementById('empty-description');
const agentIndicator = document.getElementById('agent-indicator');
const fitButton = document.getElementById('fit');
const gridButton = document.getElementById('grid-toggle');
const helpButton = document.getElementById('help-toggle');
const help = document.getElementById('navigation-help');
const renderer = new THREE.WebGLRenderer({ antialias: true, alpha: true });
renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
renderer.outputColorSpace = THREE.SRGBColorSpace;
renderer.domElement.tabIndex = 0;
renderer.domElement.setAttribute('role', 'application');
renderer.domElement.setAttribute('aria-label', '3D model viewer. Use arrow keys to orbit, plus or minus to zoom, and Home to fit the model.');
host.appendChild(renderer.domElement);
const scene = new THREE.Scene();
const camera = new THREE.PerspectiveCamera(36, 1, 0.001, 10000);
camera.position.set(2, 1.5, 2);
const controls = new OrbitControls(camera, renderer.domElement);
controls.enableDamping = false;
controls.screenSpacePanning = true;
const ambient = new THREE.HemisphereLight(0xffffff, 0xa0a6ad, 2.2);
scene.add(ambient);
const key = new THREE.DirectionalLight(0xffffff, 2.4);
key.position.set(3, 6, 5);
scene.add(key);
const fill = new THREE.DirectionalLight(0xd8e3ff, 0.65);
fill.position.set(-4, 2, -3);
scene.add(fill);
const grid = new THREE.GridHelper(2, 20, 0xaab3c0, 0xd1d6de);
for (const material of Array.isArray(grid.material) ? grid.material : [grid.material]) {
  material.transparent = true;
  material.opacity = 0.32;
}
scene.add(grid);
const existingObjects = new Set(scene.children);
const applyEnvironment = environment(scene, renderer, key, fill, ambient, grid);
// The optional authored ground is one flat environment mesh. It isn't model
// geometry and must not force a microscopic near plane for the whole scene.
const ground = scene.children.find(node => node.isMesh && !existingObjects.has(node));
const groundBounds = new THREE.Box3();
const gridBounds = new THREE.Box3();
let model = null;
let modelBounds = null;
let modelSpan = 1;
let revision = -1;
let pending = null;
const loader = new GLTFLoader();
const eye = new THREE.Vector3(), direction = new THREE.Vector3();

function refreshEnvironmentBounds() {
  if (ground?.visible) groundBounds.setFromObject(ground);
  else groundBounds.makeEmpty();
  // Grid visibility may toggle independently of the environment.
  gridBounds.setFromObject(grid);
}

function applyCameraClipping(cam, bounds = modelBounds, span = modelSpan) {
  if (!bounds || bounds.isEmpty()) return;
  cam.updateMatrixWorld();
  const matrix = cam.matrixWorld.elements;
  eye.set(matrix[12], matrix[13], matrix[14]);
  direction.set(-matrix[8], -matrix[9], -matrix[10]);
  const distance = viewDepthInterval(bounds, eye, direction);
  const tanV = cam.isPerspectiveCamera
    ? Math.tan(THREE.MathUtils.degToRad(cam.fov / 2)) / cam.zoom
    : 0;
  const tanH = tanV * cam.aspect;
  for (const [visible, surface] of [[ground?.visible, groundBounds], [grid.visible, gridBounds]]) {
    if (!visible || surface.isEmpty()) continue;
    const interval = viewDepthInterval(surface, eye, direction);
    if (interval.far <= 0) continue;
    distance.far = Math.max(distance.far, interval.far);
    if (cam.isPerspectiveCamera) {
      const front = flatSurfaceNear(
        eye.y, surface.min.y, direction.y, matrix[1], matrix[5], tanH, tanV,
      );
      // Intersect the infinite-plane estimate with the finite surface's depth
      // interval. If the plane cannot meet these forward rays, leave near alone.
      const nearest = Math.max(front, interval.near);
      if (nearest <= interval.far) distance.near = Math.min(distance.near, nearest);
    }
  }
  const { near, far } = clipPlanes(distance, span, cam.isPerspectiveCamera);
  if (cam.near !== near || cam.far !== far) {
    cam.near = near;
    cam.far = far;
    cam.updateProjectionMatrix();
  }
}

function draw() {
  applyCameraClipping(camera);
  renderer.render(scene, camera);
}
const player = document.getElementById('player');
const play = document.getElementById('play');
const scrub = document.getElementById('scrub');
const loop = document.getElementById('loop');
const clock = document.getElementById('clock');
const reduce = matchMedia('(prefers-reduced-motion: reduce)');
let mixer, action, motionBounds, raf, previousTime, playing = false, elapsed = 0;
function reduced() {
  return reduce.matches || document.documentElement.dataset.reducedMotion === 'true';
}
function seek(seconds) {
  if (!action) return;
  elapsed = Math.min(seconds, action.getClip().duration);
  // Evaluate a fixed pose, including the last frame of non-looping clips.
  action.time = elapsed;
  mixer.update(0);
  scrub.value = elapsed;
  clock.textContent = elapsed.toFixed(2) + 's';
  draw();
}
function tick(now) {
  if (!playing) return;
  const duration = action.getClip().duration;
  let next = elapsed + (now - previousTime) / 1000;
  previousTime = now;
  if (next >= duration) {
    if (loop.getAttribute('aria-pressed') === 'true') next %= duration;
    else setPlaying(false);
  }
  seek(next);
  if (playing) raf = requestAnimationFrame(tick);
}
function setPlaying(on) {
  cancelAnimationFrame(raf);
  playing = on && !!action;
  play.setAttribute('aria-label', playing ? 'Pause' : 'Play');
  play.title = playing ? 'Pause' : 'Play';
  play.dataset.playing = String(playing);
  if (playing) {
    if (elapsed >= action.getClip().duration) seek(0);
    previousTime = performance.now();
    raf = requestAnimationFrame(tick);
  }
}
function stopClip() {
  setPlaying(false);
  mixer?.stopAllAction();
  if (mixer) mixer.uncacheRoot(mixer.getRoot());
  mixer = action = motionBounds = null;
  player.hidden = true;
}
function loadClip(clip) {
  if (!clip || !(clip.duration > 0)) return;
  mixer = new THREE.AnimationMixer(model);
  action = mixer.clipAction(clip);
  action.setLoop(THREE.LoopOnce, 1).play();
  action.paused = true;
  scrub.max = clip.duration;
  loop.setAttribute('aria-pressed', String(!!model.userData.keelLoop));
  // Fit the travel of moving parts once per clip. Only update animated
  // subtrees while sampling so large static assemblies stay inexpensive.
  motionBounds = new THREE.Box3();
  const roots = [];
  model.traverse(node => {
    if (node.userData.keelTrack && !node.parent.userData.keelTrack) roots.push(node);
  });
  model.updateMatrixWorld(true);
  for (let i = 0; i <= 48; i++) {
    action.time = clip.duration * i / 48;
    mixer.update(0);
    for (const root of roots) motionBounds.expandByObject(root);
  }
  player.hidden = false;
  seek(0);
  motionBounds.expandByObject(model);
  setPlaying(!reduced() && !document.hidden);
}
play.onclick = () => setPlaying(!playing);
document.getElementById('restart').onclick = () => { seek(0); setPlaying(true); };
loop.onclick = () => loop.setAttribute('aria-pressed', String(loop.getAttribute('aria-pressed') !== 'true'));
scrub.oninput = () => { setPlaying(false); seek(Number(scrub.value)); };
reduce.onchange = () => { if (reduced()) setPlaying(false); };
document.addEventListener('visibilitychange', () => { if (document.hidden) setPlaying(false); });
function resize() {
  const w = Math.max(1, host.clientWidth);
  const h = Math.max(1, host.clientHeight);
  camera.aspect = w / h;
  camera.updateProjectionMatrix();
  renderer.setSize(w, h, false);
  draw();
}
controls.addEventListener('change', draw);
new ResizeObserver(resize).observe(host);
function initialDirection() {
  return [1.65, scene.userData.outdoor ? .32 : 1.3, 1.65];
}
function frame() {
  if (!model) return;
  const box = modelBounds;
  if (!box || box.isEmpty()) return;
  const center = box.getCenter(new THREE.Vector3());
  const size = box.getSize(new THREE.Vector3());
  const radius = Math.max(size.x, size.y, size.z, 0.001);
  // Fit the bounding sphere to the narrower field of view so a tall, narrow
  // side panel does not crop the model horizontally.
  const sphereRadius = Math.max(size.length() / 2, 0.0005);
  const verticalHalfFov = THREE.MathUtils.degToRad(camera.fov / 2);
  const horizontalHalfFov = Math.atan(Math.tan(verticalHalfFov) * camera.aspect);
  const distance = sphereRadius / Math.sin(Math.min(verticalHalfFov, horizontalHalfFov)) * 1.15;
  controls.target.copy(center);
  camera.position.copy(center).add(new THREE.Vector3(...initialDirection()).normalize().multiplyScalar(distance));
  controls.minDistance = radius / 100;
  controls.maxDistance = radius * 100;

  controls.update();
  draw();
}
function dispose(root) {
  root?.traverse(node => {
    node.geometry?.dispose();
    const materials = Array.isArray(node.material) ? node.material : [node.material];
    for (const material of materials) material?.dispose();
  });
}
function setReady(ready) {
  sceneStatus.hidden = ready;
  hint.hidden = ready;
  fitButton.disabled = !ready;
}
function setActivity(active, reduced, accent) {
  if (reduced && document.documentElement.dataset.reducedMotion !== 'true') setPlaying(false);
  agentIndicator.hidden = !active;
  document.documentElement.dataset.agentActive = String(active);
  document.documentElement.dataset.reducedMotion = String(reduced);
  document.documentElement.style.setProperty('--agent-accent', accent);
  emptyTitle.textContent = active ? 'Keel is working' : 'Start with an idea';
  emptyDescription.textContent = active ? 'Working on this 3D scene.' : 'Ask Keel to create a 3D model in this chat.';
}
function setHelp(open) {
  help.hidden = !open;
  helpButton.setAttribute('aria-expanded', String(open));
}
fitButton.addEventListener('click', frame);
gridButton.addEventListener('click', () => {
  grid.visible = !grid.visible;
  syncGrid();
  draw();
});
function syncGrid() {
  gridButton.setAttribute('aria-pressed', String(grid.visible));
  gridButton.title = grid.visible ? 'Hide grid' : 'Show grid';
}
helpButton.addEventListener('click', () => setHelp(help.hidden));
document.addEventListener('pointerdown', event => {
  if (!help.hidden && !help.contains(event.target) && !helpButton.contains(event.target)) setHelp(false);
});
document.addEventListener('keydown', event => {
  if (event.key === 'Escape' && !help.hidden) {
    setHelp(false);
    helpButton.focus();
  }
});
renderer.domElement.addEventListener('keydown', event => {
  if (event.key === 'Home') {
    event.preventDefault();
    frame();
    return;
  }
  const orbit = new THREE.Spherical().setFromVector3(camera.position.clone().sub(controls.target));
  switch (event.key) {
    case 'ArrowLeft': orbit.theta -= 0.14; break;
    case 'ArrowRight': orbit.theta += 0.14; break;
    case 'ArrowUp': orbit.phi -= 0.14; break;
    case 'ArrowDown': orbit.phi += 0.14; break;
    case '+': case '=': orbit.radius = Math.max(controls.minDistance, orbit.radius / 1.15); break;
    case '-': case '_': orbit.radius = Math.min(controls.maxDistance, orbit.radius * 1.15); break;
    default: return;
  }
  event.preventDefault();
  orbit.makeSafe();
  camera.position.copy(controls.target).add(new THREE.Vector3().setFromSpherical(orbit));
  controls.update();
  draw();
});
window.keelModel = {
  setActivity,
  setTheme(dark) {
    document.documentElement.dataset.theme = dark ? 'dark' : 'light';
    const materials = Array.isArray(grid.material) ? grid.material : [grid.material];
    materials[0].color.setHex(dark ? 0x738092 : 0xaab3c0);
    if (materials[1]) materials[1].color.setHex(dark ? 0x424a56 : 0xd1d6de);
    draw();
  },
  begin(bytes, nextRevision) {
    if (!Number.isSafeInteger(bytes) || bytes < 0 || bytes > 134217728) throw new Error('Model exceeds preview limit');
    if (!Number.isSafeInteger(nextRevision) || nextRevision < 0) throw new Error('Invalid revision');
    pending = { bytes, revision: nextRevision, chunks: [], received: 0 };
  },
  append(encoded) {
    if (!pending || typeof encoded !== 'string') throw new Error('No model transfer');
    const text = atob(encoded);
    const chunk = new Uint8Array(text.length);
    for (let i = 0; i < text.length; i++) chunk[i] = text.charCodeAt(i);
    pending.received += chunk.length;
    if (pending.received > pending.bytes) { pending = null; throw new Error('Model transfer is too large'); }
    pending.chunks.push(chunk);
  },
  async commit() {
    if (!pending || pending.received !== pending.bytes) throw new Error('Incomplete model transfer');
    const input = pending;
    pending = null;
    if (input.revision <= revision) return false;
    const bytes = new Uint8Array(input.bytes);
    let offset = 0;
    for (const chunk of input.chunks) { bytes.set(chunk, offset); offset += chunk.length; }
    const gltf = await new Promise((resolve, reject) => loader.parse(bytes.buffer, '', resolve, reject));
    if (input.revision <= revision) { dispose(gltf.scene); return false; }
    const first = !model;
    const previous = model;
    stopClip();
    model = gltf.scene;
    scene.add(model);
    if (previous) scene.remove(previous);
    dispose(previous);
    revision = input.revision;
    setReady(true);
    const restBounds = new THREE.Box3().setFromObject(model);
    modelBounds = restBounds;
    const restSize = restBounds.getSize(new THREE.Vector3());
    modelSpan = Math.max(restSize.x, restSize.y, restSize.z, .000001);
    loadClip(gltf.animations[0]);
    const bounds = modelBounds = motionBounds ?? restBounds;
    const modelSize = bounds.getSize(new THREE.Vector3());
    modelSpan = Math.max(modelSize.x, modelSize.y, modelSize.z, .000001);
    const settings = model.userData.keelEnvironment;
    const keepGrid = previous && JSON.stringify(previous.userData.keelEnvironment) === JSON.stringify(settings);
    const visible = grid.visible;
    applyEnvironment(model, bounds, settings);
    refreshEnvironmentBounds();
    if (keepGrid) grid.visible = visible;
    syncGrid();
    if (first || action || !keepGrid) frame(); else draw();
    return true;
  },
  clear(nextRevision) {
    if (nextRevision <= revision) return false;
    stopClip();
    if (model) { scene.remove(model); dispose(model); model = null; }
    modelBounds = null;
    camera.near = .001;
    camera.far = 10000;
    camera.updateProjectionMatrix();
    revision = nextRevision;
    applyEnvironment(null, new THREE.Box3(new THREE.Vector3(-.5,0,-.5), new THREE.Vector3(.5,1,.5)));
    syncGrid();
    setReady(false);
    draw();
    return true;
  },
  // Called only on an isolated, offscreen page. Render without panel chrome.
  capture({ size, view, time }) {
    if (!model) throw new Error('No scene');
    size ??= 768;
    if (!Number.isInteger(size) || size < 64 || size > 1024) throw new Error('Invalid size');
    setPlaying(false);
    if (time != null) seek(time);
    else if (mixer) mixer.stopAllAction();
    model.updateMatrixWorld(true);
    const bounds = new THREE.Box3().setFromObject(model);
    const center = bounds.getCenter(new THREE.Vector3());
    const boundsSize = bounds.getSize(new THREE.Vector3());
    const radius = Math.max(.0005, boundsSize.length() / 2);
    const span = Math.max(boundsSize.x, boundsSize.y, boundsSize.z, .000001);
    const directions = {front:[0,0,1], back:[0,0,-1], left:[-1,0,0], right:[1,0,0], top:[0,1,0], iso:initialDirection()};
    const views = view == null || view === 'quad' ? ['front','right','top','iso'] : [view];
    if (!scene.background) scene.background = new THREE.Color(0xf2f3f5);
    renderer.setPixelRatio(1);
    renderer.setSize(size, size, false);
    renderer.setScissorTest(true);
    const half = Math.floor(size/2);
    const extent = radius * 1.12;
    views.forEach((name, i) => {
      if (!Object.hasOwn(directions, name)) throw new Error('Invalid view');
      const cam = name === 'iso' ? camera.clone() : new THREE.OrthographicCamera(-extent, extent, extent, -extent);
      const distance = name === 'iso' ? extent / Math.sin(THREE.MathUtils.degToRad(cam.fov/2)) : radius * 3;
      if (name === 'top') cam.up.set(0,0,-1);
      cam.position.copy(center).addScaledVector(new THREE.Vector3(...directions[name]).normalize(), distance);
      cam.aspect = 1;
      cam.lookAt(center);
      cam.updateProjectionMatrix();
      applyCameraClipping(cam, bounds, span);
      const x = i % 2 ? half : 0, y = views.length > 1 && i < 2 ? half : 0;
      const w = views.length === 1 ? size : x ? size-half : half;
      const h = views.length === 1 ? size : y ? size-half : half;
      renderer.setViewport(x,y,w,h);
      renderer.setScissor(x,y,w,h);
      renderer.render(scene,cam);
    });
    return renderer.domElement.toDataURL('image/png').split(',')[1];
  },
  state() { return { revision, hasModel: !!model }; }
};
resize();
