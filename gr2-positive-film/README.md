# Ricoh GR II Positive Film → Fujifilm X100VI / X-T5

Estrazione 1:1 del look **Positive Film** dal firmware originale **Ricoh GR II v3.00** (`rg2_v003.frm` / `A:/isp/IQ.bin`, verificato sui digest golden di `grkit`), conversione in LUT `.cube` e ottimizzazione hardware diretta sull'**X-Processor 5 della Fujifilm X100VI** tramite i 24 tasselli ColorChecker della scena studio controllata DPReview.

---

## 1. Ricetta finale in-camera X100VI (`ricoh-gr2-positive-film`)
Ottimizzata direttamente su hardware reale X100VI (confrontando tutte le principali Film Simulation in CIEDE2000: **REALA ACE** ha battuto Astia, PRO Neg. Hi/Std, Provia, Classic Chrome e Classic Neg.):

| Parametro | Valore |
|---|---|
| **Film Simulation** | **`REALA ACE`** |
| **Dynamic Range** | `DR100` *(o `DR200` in scene ad altissimo contrasto)* |
| **Highlight** | **`-1.5`** |
| **Shadow** | **`+1.0`** *(o `+1.5` per neri leggermente più secchi)* |
| **Color** | **`-1`** |
| **Color Chrome Effect** | **`Weak`** |
| **Color Chrome FX Blue** | **`Weak`** |
| **White Balance** | `Auto` / `Daylight` — **WB Shift:** **`R: +1, B: +1`** |
| **Sharpness / NR / Clarity / Grain** | `+1` / `-4` / `0` / `Off` |
| **Exposure Compensation** | **`0 EV`** |

- **Precisione misurata sul ColorChecker (24 tasselli vs vero firmware GR II v3.00):**
  - **$\Delta E_{2000}$ medio:** **`4.55`** (`Neutral 8: 0.22`, `White: 1.21`, `Neutral 6.5: 1.99`, `Orange: 2.55`, `Blue: 2.94`, `Foliage: 3.02`, `Purplish Blue: 3.04`, `Light Skin: 3.40`, `Blue Sky: 3.47`)
- **Confronto visivo affiancato** (vero GR II Positive Film a sinistra vs ricetta in-camera X100VI a destra): `match/final_in_camera_proof.jpg`

La ricetta è inclusa ufficialmente in `data/extra_recipes.json`, `data/recipes.json` (slug: `ricoh-gr2-positive-film`) e `gr2-positive-film/recipe/gr2-positive-film-x100vi.json`.

---

## 2. LUT `.cube` (`luts/`)
Per la massima fedeltà in post-produzione (superando il limite del singolo slider `Color` in-camera sui verdi puri):

- **Copia 1:1 del firmware Ricoh GR II (`GR II Standard → GR II Positive Film`)**:
  - `luts/ricoh-gr2-positive-film-33.cube` (33×33×33, universale: Lightroom/ACR, Capture One, mobile)
  - `luts/ricoh-gr2-positive-film-65.cube` (65×65×65, alta precisione: DaVinci Resolve, Photoshop, Affinity)
  - Errore mediano vs pipeline hardware esatta del firmware: **0.54 / 255** (65³) e **0.61 / 255** (33³).
- **Calibrata a 0 EV per Fujifilm X-Trans 5 (`X100VI / X-T5 Provia → GR II Positive Film`)**:
  - `luts/fuji-xtrans5-provia-to-gr2-positive-film-33.cube`
  - `luts/fuji-xtrans5-provia-to-gr2-positive-film-65.cube`
  - Validazione ColorChecker vs vero GR II Positive Film: **$\Delta E_{76}$ medio `1.25`** su X-T5 Provia e **`2.80`** su X100VI Provia (a 0 EV).

---

## 3. Script e dati riproducibili
- `scripts/extract_gr2_positive.py` — estrazione dei parametri da `rg2_v003.zip` / `rg2_v003.frm`
- `scripts/generate_cube.py` — generazione delle LUT `.cube` 1:1 dal firmware
- `scripts/calibrate_fuji_xtrans5_lut.py` — calibrazione X-Trans 5 Provia → GR II Positive Film
- `scripts/auto_match_x100vi.py` — ottimizzatore automatico su hardware X100VI via `fxraw convert` (zero dipendenze)
- `data/cc_patches.json` e `data/gr2_positive_target_24.json` — misure ColorChecker
