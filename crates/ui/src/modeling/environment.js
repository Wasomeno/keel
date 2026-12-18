import * as THREE from 'three';

const presets = {
  canvas: { grid: true, shadows: 'none', ground: 'none', sun_color: '#ffffff', sun_intensity: 2.4, ambient: 2.2 },
  studio: { background: '#dbe0e8', horizon: '#f8f8fa', ground: 'studio', sun_elevation: 55, ambient: 1.9 },
  daylight: { background: '#4995df', horizon: '#e5f4fc', ground: 'grass', sky: 'cloudy', sun_elevation: 52, sun_color: '#fff4db', fog: .08 },
  'golden-hour': { background: '#757fa8', horizon: '#ffcb90', ground: 'sand', sky: 'clear', sun_color: '#ffab5c', sun_elevation: 7, sun_azimuth: 145, sun_intensity: 4.2, ambient: 1.45, fog: .12 },
  night: { background: '#080e25', horizon: '#435989', ground: 'asphalt', sky: 'clear', sun_color: '#aacaff', ambient: .65, sun_intensity: 1.8, fog: .14 },
  isometric: { background: '#e3e1fa', horizon: '#f4f1ff', ground: 'studio', sun_elevation: 60, ambient: 2.3 },
};
const surfaces = { grass: '#85a963', sand: '#d8b888', asphalt: '#515561', snow: '#edf4fa', studio: '#eeeeee' };

// A deterministic panorama shared by the canvas and offscreen previews.
// Generate once per environment change. No external textures or render loop.
function skyTexture(config, direction) {
  const canvas = document.createElement('canvas');
  canvas.width = config.sky ? 1024 : 4;
  canvas.height = config.sky ? 512 : 256;
  const ctx = canvas.getContext('2d');
  const gradient = ctx.createLinearGradient(0, 0, 0, 256);
  gradient.addColorStop(0, config.background);
  if (config.sky) gradient.addColorStop(.79, config.background);
  gradient.addColorStop(1, config.horizon);
  ctx.fillStyle = gradient;
  ctx.fillRect(0, 0, canvas.width, canvas.height);
  if (config.sky) {
    let seed = 71;
    const rand = () => (seed = seed * 16807 % 2147483647) / 2147483647;
    if (config.preset === 'night') {
      for (let i = 0; i < 650; ++i) {
        ctx.fillStyle = 'rgba(255,255,255,' + rand() * .8 + ')';
        ctx.fillRect(rand() * 1024, rand() * 230, 1, 1);
      }
    }
    if (config.sky === 'cloudy') {
      ctx.filter = 'blur(4px)';
      for (let i = 0; i < 28; ++i) {
        const x = rand() * 1024, y = 50 + rand() * 185;
        const width = 12 + rand() * 34;
        for (let j = 0; j < 10; ++j) {
          const dx = (rand() - .5) * width * 2;
          const r = width * (.15 + .35 * rand());
          ctx.fillStyle = config.preset === 'night' ? '#94a2c117' : '#ffffff28';
          for (const offset of [-1024, 0, 1024]) {
            ctx.beginPath();
            ctx.ellipse(x + dx + offset, y - r * .3, r * 1.8, r * .6, 0, 0, 2 * Math.PI);
            ctx.fill();
          }
        }
      }
      ctx.filter = 'none';
    }
    const x = 512 + Math.atan2(direction.z, direction.x) * 512 / Math.PI;
    const y = 256 - Math.asin(direction.y) * 512 / Math.PI;
    for (const offset of [-1024, 0, 1024]) {
      const glow = ctx.createRadialGradient(x + offset, y, 0, x + offset, y, 60);
      glow.addColorStop(0, '#fffef1');
      glow.addColorStop(.08, '#fffef1');
      glow.addColorStop(.1, config.sun_color + '88');
      glow.addColorStop(1, config.sun_color + '00');
      ctx.fillStyle = glow;
      ctx.fillRect(0, 0, 1024, 512);
    }
  }
  const texture = new THREE.CanvasTexture(canvas);
  texture.colorSpace = THREE.SRGBColorSpace;
  if (config.sky) texture.mapping = THREE.EquirectangularReflectionMapping;
  return texture;
}

export function environment(scene, renderer, key, fill, ambient, grid) {
  const floor = new THREE.Mesh(new THREE.PlaneGeometry(1, 1));
  floor.rotation.x = -Math.PI / 2;
  floor.receiveShadow = true;
  floor.visible = false;
  scene.add(floor, key.target);
  const shadow = key.shadow;
  shadow.mapSize.setScalar(1024);
  shadow.bias = -.00025;
  renderer.shadowMap.type = THREE.PCFShadowMap;
  let texture, backgroundKey;
  return (model, bounds, settings = {}) => {
    const config = {
      grid: false, shadows: 'soft', sun_azimuth: -58, sun_elevation: 42,
      sun_color: '#fff9ee', sun_intensity: 2.8, ambient: 1.8, fog: 0,
      ...presets[settings.preset ?? 'canvas'], ...settings,
    };
    if (settings.background && !settings.horizon && !settings.sky) {
      config.horizon = config.background;
      config.sky = null;
    }
    config.background ??= config.horizon ?? (config.sky ? '#4995df' : null);
    config.horizon ??= config.sky ? '#e5f4fc' : config.background;
    const center = bounds.getCenter(new THREE.Vector3());
    const span = Math.max(.001, bounds.getSize(new THREE.Vector3()).length());
    const az = THREE.MathUtils.degToRad(config.sun_azimuth);
    const el = THREE.MathUtils.degToRad(config.sun_elevation);
    const direction = new THREE.Vector3(Math.cos(az)*Math.cos(el), Math.sin(el), -Math.sin(az)*Math.cos(el));
    if ((!settings.preset || settings.preset === 'canvas') && settings.sun_azimuth == null && settings.sun_elevation == null) {
      direction.set(3, 6, 5).normalize();
    }
    key.target.position.copy(center);
    key.position.copy(center).addScaledVector(direction, span * 2);
    key.color.set(config.sun_color);
    key.intensity = config.sun_intensity;
    ambient.intensity = config.ambient;
    fill.intensity = config.ambient * .295;
    const signature = JSON.stringify(settings);
    if (signature !== backgroundKey) {
      texture?.dispose();
      texture = null;
      if (config.background && (config.sky || config.background !== config.horizon)) {
        texture = skyTexture(config, direction);
      }
      scene.background = texture ?? (config.background ? new THREE.Color(config.background) : null);
      scene.environment = config.sky ? texture : null;
      scene.environmentIntensity = config.preset === 'night' ? .18 : .32;
      backgroundKey = signature;
    }
    scene.fog = config.fog ? new THREE.FogExp2(config.horizon ?? '#cbd5e2', config.fog / span) : null;
    const shadows = config.shadows !== 'none';
    renderer.shadowMap.enabled = key.castShadow = shadows;
    shadow.radius = config.shadows === 'soft' ? 4 : 0;
    shadow.normalBias = span * .0005;
    Object.assign(shadow.camera, { left:-span, right:span, top:span, bottom:-span, near:span*.01, far:span*12 });
    shadow.camera.updateProjectionMatrix();
    model?.traverse(node => {
      if (node.isMesh) node.castShadow = node.receiveShadow = shadows;
    });
    floor.visible = config.ground !== 'none';
    floor.material.dispose();
    floor.material = config.ground === 'studio' && !config.ground_color
      ? new THREE.ShadowMaterial({ opacity:.24 })
      : new THREE.MeshStandardMaterial({ color:config.ground_color ?? surfaces[config.ground], roughness:.94 });
    floor.position.set(center.x, bounds.min.y - span * .0002, center.z);
    floor.scale.setScalar(span * 360);
    scene.userData.outdoor = !!config.sky;
    grid.visible = config.grid;
    grid.position.set(center.x, bounds.min.y, center.z);
    grid.scale.setScalar(span * 1.5);
  };
}
