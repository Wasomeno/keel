import * as THREE from 'three';
import { OrbitControls } from 'three/addons/controls/OrbitControls.js';
import { GLTFLoader } from 'three/addons/loaders/GLTFLoader.js';

const host = document.getElementById('canvas');
const status = document.getElementById('status');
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
scene.add(new THREE.HemisphereLight(0xffffff, 0xa0a6ad, 2.2));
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
let model = null;
let revision = -1;
let pending = null;
const loader = new GLTFLoader();
function draw() { renderer.render(scene, camera); }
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
function frame() {
  if (!model) return;
  const box = new THREE.Box3().setFromObject(model);
  if (box.isEmpty()) return;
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
  camera.position.copy(center).add(new THREE.Vector3(1.65, 1.3, 1.65).normalize().multiplyScalar(distance));
  camera.near = Math.max(radius / 10000, 0.000001);
  camera.far = radius * 1000;
  camera.updateProjectionMatrix();
  controls.minDistance = radius / 100;
  controls.maxDistance = radius * 100;
  grid.scale.setScalar(radius * 1.5);
  grid.position.y = box.min.y;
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
  sceneStatus.dataset.state = ready ? 'ready' : 'empty';
  status.textContent = ready ? 'Model ready' : 'No model yet';
  hint.hidden = ready;
  fitButton.disabled = !ready;
}
function setActivity(active, reduced, accent) {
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
  gridButton.setAttribute('aria-pressed', String(grid.visible));
  gridButton.title = grid.visible ? 'Hide grid' : 'Show grid';
  draw();
});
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
    model = gltf.scene;
    scene.add(model);
    if (previous) scene.remove(previous);
    dispose(previous);
    revision = input.revision;
    setReady(true);
    if (first) frame(); else draw();
    return true;
  },
  clear(nextRevision) {
    if (nextRevision <= revision) return false;
    if (model) { scene.remove(model); dispose(model); model = null; }
    revision = nextRevision;
    setReady(false);
    draw();
    return true;
  },
  state() { return { revision, hasModel: !!model }; }
};
resize();
