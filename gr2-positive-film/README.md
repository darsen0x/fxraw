# Ricoh GR II Positive Film → Fujifilm X100VI / X-T5

Estrazione 1:1 del look **Positive Film** dal firmware originale **Ricoh GR II v3.00** (`rg2_v003.frm` / `A:/isp/IQ.bin`, verificato sui digest golden di `grkit`), conversione in LUT `.cube` e calibrazione per **Fujifilm X-Trans 5 (X100VI / X-T5)** tramite la scena studio controllata DPReview (ColorChecker 24 tasselli + 4 ritratti + ruota colori + foliage).

---

## Contenuto della cartella

### 1. LUT `.cube` (`luts/`)
- **Copia 1:1 del firmware Ricoh GR II (`GR II Standard → GR II Positive Film`)**:
  - `luts/ricoh-gr2-positive-film-33.cube` (33×33×33, universale: Lightroom/ACR, Capture One, mobile)
  - `luts/ricoh-gr2-positive-film-65.cube` (65×65×65, alta precisione: DaVinci Resolve, Photoshop, Affinity)
  - Errore mediano rispetto alla pipeline hardware esatta del firmware: **0.54 / 255** (65³) e **0.61 / 255** (33³).
- **Versione calibrata a 0 EV per Fujifilm X-Trans 5 (`X100VI / X-T5 Provia → GR II Positive Film`)**:
  - `luts/fuji-xtrans5-provia-to-gr2-positive-film-33.cube`
  - `luts/fuji-xtrans5-provia-to-gr2-positive-film-65.cube`
  - Compensa le differenze di base tra Fujifilm Provia (X-Trans 5 HR + X-Processor 5) e Ricoh GR II Standard (verdi/giallo-verdi molto più saturi su Fuji, blu più ciano) a **0 EV reali** (senza boost di esposizione).
  - Validazione su 24 tasselli ColorChecker vs vero GR II Positive Film:
    - Su **X-T5 Provia**: $\Delta E_{76}$ medio **`1.25`** (max `4.18`)
    - Su **X100VI Provia (mai vista in calibrazione, a 0 EV)**: $\Delta E_{76}$ medio **`2.80`** *(contro `5.12` con la LUT generica e `10.98` senza LUT)*

### 2. Riferimenti per `fxraw serve` → Match film (`match/`)
- `match/ref_x100vi_positive_film_0ev.jpg` — **consigliato come primo target in `Match film`**: allineato 1:1 al pixel con il `.RAF` studio DPReview della X100VI e a **0 EV reali**.
- `match/ref_gr2_positive_film_true.jpg` — **riferimento puro dal firmware GR II** applicato allo scatto studio GR II Standard *(nota: lo scatto studio DPReview della X100VI è circa `-0.38 EV` rispetto a GR II / X-T5, quindi sottrai `1/3 EV` dall'`exposure_comp` risultante se usi questo file)*.
- `match/comparison_proof.jpg` — confronto visivo affiancato su ColorChecker, 4 ritratti, ruota colori e foliage:
  1. Sinistra: Fujifilm X100VI Provia originale
  2. Centro: Vero Ricoh GR II Positive Film (firmware v3.00 su foto GR II)
  3. Destra: Fujifilm X100VI + LUT calibrata

### 3. Ricetta X100VI / X-T5 calibrata (`recipe/gr2-positive-film-x100vi.json`)

Base consigliata (**Classic Chrome**, per riprodurre il taglio di saturazione sui verdi `-43%` / giallo-verdi `-64%` mantenendo rossi e blu carichi e grigi neutri):

| Parametro | Valore | Perché (dai dati reali) |
|---|---|---|
| **Film Simulation** | `Classic Chrome` | Abbatte i verdi/gialli ipersaturi di Provia, tiene i grigi neutri |
| **Dynamic Range** | `DR200` *(o `DR100`)* | Spalla morbida sulle alte luci |
| **Highlight** | `-1.5` | Comprime il bianco (`221 → 215`) come la curva del firmware |
| **Shadow** | `+1.5` *(o `+2`)* | Chiude i neri (`26 → 16`) |
| **Color** | `+3` *(o `+2`)* | Riporta densità su rossi (`+15%`) e blu (`+11%`) |
| **Color Chrome Effect** | `Strong` | Scurisce e satura rossi e incarnati scuri |
| **Color Chrome FX Blue** | `Strong` | Rende i blu profondi e scuri come il firmware |
| **White Balance** | `Auto` / `Daylight` (`R: +1, B: +1`) | Leggerissima tinta magenta per ripulire gli incarnati (`-5°/-8°` verso il rosato) |
| **Sharpness / NR / Clarity / Grain** | `+1` / `-4` / `0` / `Off` | Micro-contrasto pulito tipo GR II |
| **Exposure Comp.** | `0` a `+1/3 EV` | Apre leggermente i mezzitoni (`110 → 118`) |

---

## Come continuare sul tuo PC con `fxraw` (ricerca automatica sulla X100VI)

1. Fai `git pull` del repo sul tuo PC e copia il file studio RAW della X100VI (scaricato da DPReview, ISO 200 f/5.6 1/80) dentro `gr2-positive-film/match/x100vi.raf`.
2. Collega la **Fujifilm X100VI** via USB-C in modalità **USB RAW CONV.**
3. Avvia la web UI di `fxraw` sulla cartella `match`:
   ```sh
   fxraw serve gr2-positive-film/match
   ```
   *(aggiungi `sudo` se non hai già eseguito `sudo fxraw setup`)*
4. Seleziona **`x100vi.raf`**, premi **`M`** (*Match film*) e trascina dentro **`ref_x100vi_positive_film_0ev.jpg`** (e opzionalmente ripeti con **`ref_gr2_positive_film_true.jpg`** come controprova).
5. Al termine clicca **Save JPEG + recipe**: `fxraw` salverà `x100vi-match.json` e `x100vi-match.jpg` con i parametri ottimali misurati direttamente sul processore X-Processor 5 della tua X100VI.
