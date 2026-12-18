# Local 3D viewer

`viewer.min.js` is a browser bundle of `viewer.js` with Three.js 0.187.0,
including its GLTFLoader and OrbitControls. Three.js is MIT-licensed; its
license is in `THREE-LICENSE` and is included in Keel's app bundle. The npm
package's published SHA-512 integrity is:

`sha512-Qiu7R+Cmh8CstZsY1uJOSWnVlfo7ZtNLV7mF8Jltk3LB3AtDu9cRZlcnRKkAk8Y4z6KKw35z7Y7Urd7jWY8etA==`

To rebuild, put the pinned package in a disposable directory's
`node_modules/three`, copy `viewer.js`, `environment.js`, and `camera_clipping.mjs` there, and run
`bun build viewer.js --target=browser --minify --outfile viewer.min.js`.
Copy the resulting bundle back next to the source. The app uses the bundle
offline; the HTML shell loads no external resources.

Run the clipping math tests with `node --test camera_clipping.test.mjs`.
