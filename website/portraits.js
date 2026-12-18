// Static path data from the native 128-unit ink_paths.in and doctor_paths.in.
(function () {
  'use strict';
  const paths = {
    BODY: new Path2D("M 12 119 C 15 101 31 93 51 89 L 77 89 C 97 93 113 101 116 119 Q 116 121 113 121 L 15 121 Q 12 121 12 119 Z"),
    NECK: new Path2D("M 53 79 L 75 79 L 76 93 Q 65 105 52 93 Z"),
    CREW: new Path2D("M 46 96 C 52 107 75 107 82 96"),
    POINT: new Path2D("M 52 91 L 64 100 L 54 108 L 44 95 Z M 76 91 L 64 100 L 74 108 L 84 95 Z"),
    LAPEL: new Path2D("M 50 91 L 64 114 L 78 91 Z"),
    LAPEL_MARK: new Path2D("M 43 96 L 39 103 L 47 104 L 44 109 L 54 117 M 85 96 L 89 103 L 81 104 L 84 109 L 74 117"),
    EAR: new Path2D("M 37 54 C 25 45 21 63 36 66 Z M 91 54 C 103 45 107 63 92 66 Z"),
    ROUND: new Path2D("M 34 58 C 32 34 42 21 64 21 C 86 21 96 34 94 58 C 94 77 80 89 64 89 C 48 89 34 77 34 58 Z"),
    OVAL: new Path2D("M 34 58 C 32 34 42 21 64 21 C 86 21 96 34 94 58 C 91 78 79 93 64 93 C 49 93 37 78 34 58 Z"),
    COILS: new Path2D("M 33 53 Q 24 49 28 40 C 20 34 26 24 33 24 C 31 16 40 11 47 14 C 51 5 61 6 66 11 C 73 4 85 9 85 16 C 96 12 102 22 98 29 C 106 32 104 43 98 45 Q 99 51 91 54 L 88 39 Q 81 41 78 34 Q 70 41 63 34 Q 55 42 48 35 Q 46 41 40 40 L 37 54 Z"),
    SWEEP: new Path2D("M 32 53 Q 25 31 41 23 C 48 12 72 17 82 8 Q 83 13 80 17 C 94 15 102 32 96 52 L 91 54 Q 90 37 80 31 C 72 39 57 41 50 39 Q 60 36 63 31 Q 51 39 40 40 L 37 54 Z"),
    CROP: new Path2D("M 32 53 C 26 24 42 15 63 15 C 88 13 101 28 96 53 L 91 54 L 88 36 Q 70 39 51 34 L 47 30 L 47 35 L 40 34 L 37 54 Z"),
    BOB_BACK: new Path2D("M 20 85 C 27 73 20 48 27 33 C 39 3 91 5 101 36 C 106 53 102 72 108 85 Q 94 91 64 89 Q 34 91 20 85 Z"),
    BOB_FRONT: new Path2D("M 30 49 Q 29 14 64 14 Q 99 15 98 49 L 93 79 Q 88 68 88 39 L 69 39 L 66 31 L 65 39 Q 49 40 40 38 Q 40 62 34 78 Z"),
    SWEEP_LINE: new Path2D("M 39 31 Q 45 25 61 23"),
    BOB_LINE: new Path2D("M 30 60 Q 29 42 34 33"),
    FOCUSED: new Path2D("M 42 46 Q 46 39 56 44 Q 58 48 54 47 Q 48 45 42 46 Z M 72 44 Q 82 39 86 46 Q 80 45 74 47 Q 70 48 72 44 Z"),
    RELAXED: new Path2D("M 43 56 C 45 50 54 50 56 56 Q 49 54 43 56 Z M 72 56 C 74 50 83 50 85 56 Q 78 54 72 56 Z"),
    NOSE_SOFT: new Path2D("M 64 58 C 63 61 57 65 67 65"),
    MOUTH_QUIET: new Path2D("M 58 74 Q 64 78 71 73"),
    ROUND_BRIDGE: new Path2D("M 40 54 L 34 52 M 59 54 Q 64 50 69 54 M 88 54 L 94 52"),
    DR_COAT: new Path2D("M 49 84 C 33 87 22 97 15 116 Q 15 118 18 118 L 110 118 Q 113 118 113 116 C 108 98 97 88 79 84 L 75 88 L 64 101 L 53 88 Z"),
    DR_VEST: new Path2D("M 49 86 L 79 86 L 73 97 L 64 115 L 55 98 Z"),
    DR_LAPELS: new Path2D("M 46 90 L 40 101 L 54 99 L 63 115 M 82 90 L 88 101 L 74 99 L 65 115"),
    DR_SCOPE: new Path2D("M 77 89 C 83 92 86 98 85 105 M 51 89 Q 43 92 43 100"),
    DR_SCOPE_DETAIL: new Path2D("M 43 99 C 37 99 37 111 41 111 M 43 99 C 49 99 49 111 45 111"),
    DR_HAIR_LEFT: new Path2D("M 39 56 C 26 58 17 47 24 36 Q 21 27 34 25 Q 36 14 51 13 Q 44 20 47 33 Z"),
    DR_HAIR_RIGHT: new Path2D("M 89 56 C 103 58 111 47 104 36 Q 107 27 94 25 Q 92 14 77 13 Q 84 20 81 33 Z"),
    DR_HAIR_LINES: new Path2D("M 30 43 Q 30 35 38 32 M 98 43 Q 98 35 90 32"),
    DR_FACE: new Path2D("M 64 19 C 49 19 41 26 38 39 C 36 45 36 55 38 65 C 39 74 44 80 51 85 Q 64 95 78 85 C 85 79 89 72 90 64 C 92 54 92 44 89 37 C 86 26 77 19 64 19 Z"),
    DR_AGE_LINES: new Path2D("M 54 33 Q 63 30 74 33 M 57 38 Q 64 36 71 38"),
    DR_BROWS: new Path2D("M 44 45 Q 50 40 57 44 M 71 44 Q 77 40 84 45"),
    DR_MOUSTACHE: new Path2D("M 64 68 C 59.8 65.3 54.6 65.4 50 67.3 C 45.7 69 42.6 72.2 39 72.9 C 42.4 75.7 46.6 77 51.3 77 C 56.8 77 61.6 74.6 64 72.3 C 66.6 74.8 71.6 76.9 77 76.7 C 81.9 76.5 86.1 74.8 89 72.4 C 85.6 71.7 82.9 69.1 78.5 67.3 C 73.3 65.4 68.5 65.5 64 68 Z"),
    DR_MOUTH: new Path2D("M 59 79 Q 64 83 69 79"),
    DR_BRIDGE: new Path2D("M 60 54 Q 64 51 68 54 M 43 54 L 37 52 M 85 54 L 91 52"),
  };
  const ink = '#20211f', paper = '#fffef9';
  const tones = { Porcelain: '#fff9f0', Beige: '#e8ba95', Umber: '#bc8261' };
  const scout = { tone: 'Beige', collar: 'Crew', hair: 'Sweep', eyes: 'Open' };
  const profiles = {
    scout,
    editor: { tone: 'Porcelain', collar: 'Lapel', hair: 'Bob', eyes: 'Open', glasses: true },
    'hero-brief': { tone: 'Umber', collar: 'Point', hair: 'Coils', eyes: 'Relaxed' }
  };

  function draw(canvas) {
    const ctx = canvas.getContext('2d');
    ctx.setTransform(canvas.width / 128, 0, 0, canvas.height / 128, 0, 0);
    ctx.clearRect(0, 0, 128, 128);
    ctx.lineCap = ctx.lineJoin = 'round';
    function paint(path, fill, width, stroke = ink) {
      if (fill) {
        ctx.fillStyle = fill;
        ctx.fill(path);
      }
      if (width) {
        ctx.lineWidth = width;
        ctx.strokeStyle = stroke;
        ctx.stroke(path);
      }
    }
    function circle(x, y, radius, fill, width) {
      const path = new Path2D();
      path.arc(x, y, radius, 0, Math.PI * 2);
      paint(path, fill, width);
    }
    const p = profiles[canvas.dataset.portrait];
    if (!p) {
      const skin = '#f8dfc6', silver = '#e3e4db';
      paint(paths.DR_COAT, paper, 3.4);
      paint(paths.DR_VEST, '#65766f');
      paint(paths.DR_LAPELS, null, 2.85);
      paint(paths.DR_SCOPE, null, 3.35, '#416b5f');
      paint(paths.DR_SCOPE_DETAIL, null, 2.4);
      circle(85, 108, 3.5, '#416b5f', 1.6);
      paint(paths.DR_HAIR_LEFT, silver, 3.1);
      paint(paths.DR_HAIR_RIGHT, silver, 3.1);
      for (const x of [37, 91]) circle(x, 57, 6, skin, 3);
      paint(paths.DR_FACE, skin, 3.25);
      paint(paths.DR_HAIR_LINES, null, 1.95, '#9d9f94');
      paint(paths.DR_AGE_LINES, null, 1.75, '#a48066');
      paint(paths.DR_BROWS, null, 2.6);
      paint(paths.NOSE_SOFT, null, 2.5);
      paint(paths.DR_MOUTH, null, 2.6);
      paint(paths.DR_MOUSTACHE, silver, 2.55);
      for (const x of [52, 76]) {
        circle(x, 55, 8.7, null, 3.4);
        circle(x, 55, 2.65, ink);
      }
      paint(paths.DR_BRIDGE, null, 3);
      return;
    }
    const skin = tones[p.tone];
    if (p.hair === 'Bob') paint(paths.BOB_BACK, ink);
    paint(paths.BODY, ink);
    paint(paths.NECK, skin, 3);
    if (p.collar === 'Crew') paint(paths.CREW, null, 2.4, paper);
    else paint(paths[p.collar.toUpperCase()], paper);
    if (p.collar === 'Lapel') paint(paths.LAPEL_MARK, null, 2.3, paper);
    paint(paths.EAR, skin, 3);
    paint(paths.OVAL, skin, 3.5);
    paint(p.hair === 'Bob' ? paths.BOB_FRONT : paths[p.hair.toUpperCase()], ink);
    if (p.hair === 'Bob') paint(paths.BOB_LINE, null, 2, paper);
    if (p.hair === 'Sweep') paint(paths.SWEEP_LINE, null, 2, paper);
    if (p.eyes === 'Relaxed') paint(paths.RELAXED, ink);
    else {
      if (p.eyes === 'Focused') paint(paths.FOCUSED, ink);
      for (const x of [50, 78]) circle(x, 55, p.eyes === 'Open' ? 3.1 : 2.6, ink);
    }
    if (p.glasses) {
      for (const x of [50, 78]) circle(x, 55, 9.8, null, 3);
      paint(paths.ROUND_BRIDGE, null, 3);
    }
    paint(paths.NOSE_SOFT, null, 2.5);
    paint(paths.MOUTH_QUIET, null, 2.6);
  }

  document.querySelectorAll('canvas[data-portrait]').forEach(draw);
  const studio = document.querySelector('canvas[data-portrait="scout"]');
  document.querySelectorAll('.customizer-bar [data-part]').forEach(group => {
    const options = group.querySelectorAll('button[data-val]');
    options.forEach(option => option.addEventListener('click', () => {
      options.forEach(button => {
        button.classList.toggle('is-active', button === option);
        button.setAttribute('aria-pressed', String(button === option));
      });
      scout[group.dataset.part] = option.dataset.val;
      draw(studio);
    }));
  });
})();
