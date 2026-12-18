import assert from 'node:assert/strict';
import { test } from 'node:test';
import { clipPlanes, flatSurfaceNear, viewDepthInterval } from './camera_clipping.mjs';

const v = (x, y, z) => ({ x, y, z });
const model = { min: v(-2, 0, -3), max: v(3, 2, 5) };
const approx = (actual, expected) => assert.ok(Math.abs(actual - expected) < 1e-10,
  `expected ${expected}, got ${actual}`);

test('camera-space bounds survive rotated orbit and off-center pan', () => {
  const eye = v(10, 2, 20);
  const forward = v(-0.6, 0, -0.8);
  const d = viewDepthInterval(model, eye, forward);
  approx(d.near, 16.2);
  approx(d.far, 25.6);
  // Off-center pan changes the camera's optical depth, not the model bounds.
  const panned = viewDepthInterval(model, v(2, 2, 20), forward);
  approx(panned.near, 11.4);
  approx(panned.far, 20.8);
  const { near, far } = clipPlanes(panned, 8, true);
  assert.ok(near < panned.near && far > panned.far);
});

test('outside viewpoint keeps centimeter detail inside the D24 budget', () => {
  const span = 7.4, z = 3 * span;
  const original = { near: span / 10000, far: span * 1000 };
  const current = clipPlanes({ near: z - span / 2, far: z + span / 2 }, span, true);
  const step = ({ near, far }) => z * z * (far - near) / (near * far * (2 ** 24 - 1));
  assert.ok(step(original) > 0.03);
  assert.ok(step(current) < 0.00001);
  assert.ok(step(original) / step(current) > 20000);
});

test('inside and intersecting camera retains a valid positive near plane', () => {
  const d = viewDepthInterval(model, v(0, 1, 0), v(0, 0, -1));
  assert.deepEqual(d, { near: -5, far: 3 });
  assert.deepEqual(clipPlanes(d, 8, true), { near: .0008, far: 3.64 });
  // Results stay finite even with an empty-facing interval or broken input.
  for (const input of [clipPlanes({ near: -10, far: -2 }, 8, true),
                       clipPlanes({ near: Infinity, far: NaN }, NaN, true)]) {
    assert.ok(Number.isFinite(input.near) && Number.isFinite(input.far));
    assert.ok(input.near > 0 && input.far > input.near);
  }
});

test('a floor is protected where the corner of the view reaches it first', () => {
  // Horizontal, 45-degree corner ray toward the floor reaches y=0 at depth 4.
  approx(flatSurfaceNear(4, 0, 0, 0, 1, .8, 1), 4);
  // A banked view also has a vertical contribution from its horizontal FOV.
  approx(flatSurfaceNear(3, 0, -.2, .6, .8, .5, .5), 3 / .9);
  // Looking away from a floor need not relax the near plane.
  assert.equal(flatSurfaceNear(3, 0, .7, 0, .7, .5, .5), Infinity);
  // The inverse applies when orbiting from below the plane.
  approx(flatSurfaceNear(-4, 0, 0, 0, 1, .8, 1), 4);
});

test('orthographic capture keeps its own non-negative clip planes', () => {
  const { near, far } = clipPlanes({ near: 900, far: 910 }, 8, false);
  assert.equal(near, 0);
  assert.ok(far > 910);
});
