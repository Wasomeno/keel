// Camera-space clipping math, shared by live orbit and the isolated captures.
// XYZ use the same units and basis as the exported scene; no device-depth
// assumptions and no dependency on the orbit target.

const axes = ['x', 'y', 'z'];

export function viewDepthInterval(bounds, eye, forward) {
  const { min, max } = bounds;
  // The support points of an AABB along the view direction are two of its
  // corners. Select them directly rather than rebuilding or visiting meshes.
  let near = 0, far = 0;
  for (const axis of axes) {
    const f = forward[axis];
    const a = (min[axis] - eye[axis]) * f;
    const b = (max[axis] - eye[axis]) * f;
    near += Math.min(a, b);
    far += Math.max(a, b);
  }
  return { near, far };
}

export function flatSurfaceNear(eyeY, planeY, forwardY, rightY, upY, tanH, tanV) {
  // Rays parameterized at camera-space depth 1. The corner most steeply
  // crossing the horizontal surface produces its nearest possible depth.
  const difference = planeY - eyeY;
  if (difference === 0) return 0;
  const spread = Math.abs(rightY) * tanH + Math.abs(upY) * tanV;
  const slope = forwardY + Math.sign(difference) * spread;
  return difference * slope > 0 ? difference / slope : Infinity;
}

export function clipPlanes(distance, span, perspective) {
  const scale = Number.isFinite(span) ? Math.max(span, 0.000001) : 1;
  // Keep very close orbit usable if the viewer is inside the model. If it
  // isn't, distribute perspective precision over the actually visible space.
  const fallbackNear = Math.max(scale * 0.0001, 0.000001);
  const near = !perspective ? 0 : distance.near > 0 && Number.isFinite(distance.near)
    ? Math.max(fallbackNear, distance.near * 0.88)
    : fallbackNear;
  const safeFar = Number.isFinite(distance.far) ? distance.far : 0;
  const margin = Math.max(scale * 0.08, Math.abs(safeFar) * 0.015);
  return { near, far: Math.max(near + scale * 0.08, safeFar + margin) };
}
