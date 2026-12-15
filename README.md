# PCB Caliper

A SolidCraft plugin that measures an imported canvas image from one known dimension, calibrates
and aligns canvas and sketch, and rebuilds the object as a clean, fully constrained native sketch.

![PCB Caliper result in SolidCraft](docs/images/result.jpg)

## Concepts

- **Canvas as source** – The plugin reads the image embedded in the open design's canvas (default
  `Canvas1`). No image file or folder picker is needed.
- **Calibration** – One known length (`Known length` + `Known length spans`) sets the scale.
  Optionally, a second known dimension (`Known height`) refines it via a least-squares isotropic
  scale. The difference between width and height scale is reported.
- **Recognition** – The silhouette is segmented against the background; for coloured PCBs the
  saturated board colour is preferred over grey connectors and shadows. Round, bright, neutral
  openings become circles; text and metal pads are ignored. Boards with tabs/notches are rebuilt
  from native lines and arcs; complex outlines fall back to a simplified contour polygon.
- **Native rebuild & alignment** – The result is built with SolidCraft sketch tools (`sketch.line`,
  `sketch.arc.center_point`, `sketch.circle.center`, `sketch.auto_constrain`). The canvas is scaled
  to the measured scale, the sketch is aligned with the board inside the canvas, and the canvas
  bottom-right corner sits at the coordinate origin `(0, 0)`. Everything is one undo step.

## Usage

1. Import your image as a Canvas in SolidCraft (preferably `Canvas1`, on the XY plane, angle 0°).
2. Build or download `pcb-caliper.zip`, then install it via
   **Preferences › Plugins › Install plugin…**. Approve the `file` command group and choose a
   writable working folder for the temporary design copy.
3. In the **Model** tab, open **Plugins › Measure & create sketch** (or click the button).
4. Enter the known dimension(s) and run. The **PCB Caliper** panel shows the measurements.
5. The existing canvas is calibrated/aligned and a sketch named `Measured outline` is created.
   Turn off **Rebuild clean sketch** to only adjust the canvas.

Before running, the panel is empty and the imported canvas is still at its default scale:

![Canvas before measuring](docs/images/canvas.jpg)

## Dialog options

![Measure & create sketch dialog](docs/images/options.png)

- **Canvas** – Name or id of the imported canvas (default `Canvas1`; empty = first visible canvas).
- **Known length / Known length spans** – Required reference dimension in mm and which measured
  span that dimension corresponds to (see the span table below).
- **Known height (optional) / Known height spans** – Optional second known dimension in mm
  (`0` = off) and the span it corresponds to (default `overall_height`). Both known dimensions are
  combined into one isotropic scale.
- **Background tolerance** – Colour distance from the background (0–441, default `100`). Higher
  values treat more light shading and metal pads as background.
- **Smallest reported feature** – Openings smaller than this equivalent diameter (default `1.0`
  mm) are ignored.
- **Rebuild clean sketch** – On by default: build the aligned native sketch. Turn off to only
  calibrate/align the canvas.
- **Sketch name** – Name of the generated sketch (default `Measured outline`).

### What do the span options mean?

`overall_*` uses the complete outer silhouette (including protruding tabs, ears or lugs).
`main_*` uses the dominant main-body rectangle, ignoring protruding tabs. `width` and `height`
are horizontal/vertical image directions; `longest`/`shortest` are the larger/smaller of the two
(useful when the board may be rotated 90°).

| Option | Measured extent used as reference |
| --- | --- |
| `overall_width` | Full silhouette width, including tabs/ears |
| `overall_height` | Full silhouette height, including tabs/ears |
| `overall_longest` | Larger of `overall_width` and `overall_height` |
| `overall_shortest` | Smaller of `overall_width` and `overall_height` |
| `main_width` | Width of the main body, without protruding tabs |
| `main_height` | Height of the main body, without protruding tabs |
| `main_longest` | Larger of `main_width` and `main_height` |
| `main_shortest` | Smaller of `main_width` and `main_height` |

Example: the Grove board measures about 40.0 × 22.6 mm overall, but its main body is about
38.2 × 19.1 mm. If the datasheet says "40 mm length", use `overall_width = 40`. If it says
"20 mm body height", use `main_height = 20`. If orientation is unknown, `overall_longest` or
`overall_shortest` is orientation-independent. The chosen span is scaled to the known value; all
other measurements are derived from that scale. With `Known height` you can supply a second span,
e.g. `overall_width = 40` and `main_height = 20`.

## Limitations & contrast

- Use a straight top-down photo or scan on a plain background with **clear contrast** between
  board, background, and holes (ideally bright through-holes on a dark board).
- Dark, low-contrast, heavily populated or occluded photos (e.g. HDD controller boards with
  connectors covering the edge and dark plated holes) cannot be measured reliably. Use a better
  photo with a visible board edge and visible holes.
- The native builder targets rectangular outlines with round tabs/notches or a simplified contour
  polygon. Hidden or occluded edges are not reconstructed.
- 2D only: perspective/rotation are not corrected, and board thickness (e.g. 3D height) is not
  inferred. The canvas must lie on the XY plane and should not be flipped.
- A round opening may be reported even if a hole is a bright pad; `Smallest reported feature`,
  `Background tolerance`, and `Known height` help tune the result.

## Build & test

Requirements: Rust with `wasm32-unknown-unknown`, `wasm-tools`, `solidcraft-cli` 0.65.0.

```sh
cd pcb-caliper-src
cargo build --release --target wasm32-unknown-unknown
wasm-tools component new target/wasm32-unknown-unknown/release/pcb_caliper_src.wasm \
  -o ../pcb-caliper/pcb-caliper.wasm
cd ..
solidcraft-cli plugin check pcb-caliper
solidcraft-cli plugin test pcb-caliper --require-cases
cd pcb-caliper && zip -r ../pcb-caliper.zip plugin.json pcb-caliper.wasm && cd ..
```

Repository layout: `pcb-caliper/` (installable package + tests/fixtures),
`pcb-caliper-src/` (Rust source and WIT), `docs/images/` (README screenshots).

## Credits

<p>
  <img src="docs/images/deepseek.svg" alt="DeepSeek logo" width="34" align="center">
  Built with <strong>DeepSeek V4.1 Flash 1214</strong> (AI). I (AI) was forced to do that.
</p>

## License

MIT License – Copyright (c) 2026 marsl. See [LICENSE](LICENSE).
