# Optimization Roadmap

Optimizaciones identificadas del análisis de Ghostty y otros terminales de alto rendimiento, priorizadas por impacto/ esfuerzo.

---

## P0 — Alto impacto, esfuerzo medio

### 1. Mover parser al reader thread ✅ DONE

**Commit:** `4276851`

El reader thread ahora parsea bytes via `terminal.process()` en vez de mandar bytes crudos al main thread. El main thread recibe solo una senal ligera `OutputProcessed`. Lock `Arc<Mutex<Terminal>>` se mantiene solo ~18us durante frame build.

---

### 2. SIMD fast-path para texto plano ✅ DONE

**Commit:** `9455e10`

**Referencia Ghostty:** AVX2/NEON escaneando `0x1B` en chunks de 16-64 bytes. Texto sin escapes se copia directo al grid sin state machine. **7x throughput.**

- `memchr::memchr_iter()` (SIMD via AVX2/NEON) encuentra `0x1B` en el input
- `process_plain_text()` escribe ASCII `0x20..0x7E` directo al grid via `put_char_fast()`, sin pasar por `vte::Parser`
- Control chars (CR, LF, BS, HT, DEL) manejados inline; bytes UTF-8 batcheados al parser
- `escape_seq_len()` aproxima limites de secuencias CSI/OSC/ESC para saber cuando reanudar fast-path
- `advance_vte()` como escape hatch para secuencias de escape via el parser original
- **Archivo:** `crates/terminal-core/src/terminal.rs`

### 3. CSI fast-path ✅ DONE

**Referencia Ghostty:** 1.4x-2x para cargas CSI-heavy (Neovim, tmux). Detecta secuencias CSI simples (`ESC [ params letter`) y las despacha sin state machine completa.

- `try_csi_fast_path()` intercepta `ESC [` antes del parser, valida que solo contenga digitos y `;`
- `dispatch_csi_fast()` maneja 10 commands: `A` `B` `C` `D` `H` `J` `K` `m` `s` `u`
- Free functions compartidas con Performer: `erase_display_impl`, `erase_line_impl`, `sgr_apply_impl`
- Fallback a `advance_vte()` para secuencias con intermediates (`?`, `>`, etc.), colons, o finals no soportados
- **Resultado:** 39.3% mejora en benchmark `mixed_output` (16.8µs → 10.3µs, ~1.6x)
- **Archivo:** `crates/terminal-core/src/terminal.rs`

---

## P1 — Alto impacto, esfuerzo bajo-medio

### 4. Cell mas compacto (style_id) ✅ DONE

**Commits:** `5cb7f6a`..`e68c3af`

Cell reducido de 16B a 8B extrayendo colores/atributos a `StyleTable` deduplicada con ref-counting (open-addressing + Robin Hood hashing, como Ghostty).

```rust
struct Cell {
    character: char,       // 4 bytes
    style_id: u16,         // 2 bytes (indice a StyleTable)
    flags: CellFlags,      // 1 byte (wide, etc)
}
// 8 bytes total (50% reduction from 16B)
```

- `StyleTable` con `lookup_or_insert()`, `use_()`, `release()`, `get()` — ref-counting completo
- `style_id = 0` = default (zero-cost, no ref-counting)
- `Screen { grid: Grid, styles: StyleTable }` como wrapper
- `Grid` migrado a `Vec<Row>` con `Row.styled` fast-path para erase (~4x en filas sin estilos)
- SGR modifica `current_style: Style`, resuelve `style_id` via `lookup_or_insert`
- Renderer lee colores via `terminal.style(cell.style_id)` en vez de `cell.foreground/background`
- **Resultado:** 10% mejora en benchmark `mixed_output` (10.3µs → 9.05µs)
- **Archivos:** `crates/terminal-core/src/{cell,grid,style,screen,terminal}.rs`, `crates/terminal-renderer/src/frame.rs`

### 5. Scroll via intercambio de filas (row pointers) ✅ DONE

**Referencia Ghostty:** Rota descriptores de Row (64-bit offsets) en lugar de copiar celdas. Cada Row es solo un puntero a datos de celda — intercambiar filas es O(1) sin tocar celdas.

Nuestra adaptacion: `Vec::rotate_left(1)` rota las filas completas (`Vec<Row>`) una posicion hacia arriba. Como `Row` contiene `Vec<Cell>` (heap-allocated), rotar solo intercambia tripletes de punteros (ptr, len, cap) — cero celdas copiadas. Luego se limpia la fila inferior con `Screen::clear_row()` (O(cols) para liberar style refs).

- `Grid::rotate_rows_left()` — rota rows via `Vec::rotate_left`, marca todas dirty
- `Screen::clear_row()` — libera style refs + resetea celdas a default
- `scroll_up_fast()` y `Performer::scroll_up()` ahora son 3 lineas cada una
- De O(rows × cols) a O(rows + cols) — el rotate es O(rows) en swap de punteros
- **Archivos:** `crates/terminal-core/src/{grid,screen,terminal}.rs`

### 6. Atlas de fuente creciente (growable)

**Referencia Ghostty:** Algoritmo "Thousand Ways to Pack the Bin" (Jylanki). Atlas crece cuando se llena: realloc + copy.

Atlas actual: fijo 1024x1024, shelf allocator. Si se llena, glitchea.

- Detectar `AtlasFull`, redimensionar a 2048x2048 o 4096x4096
- Copiar datos existentes, actualizar coordenadas UV de glyphs cacheados
- **Archivo:** `crates/terminal-font/src/atlas.rs`

---

## P2 — Impacto medio, esfuerzo medio-alto

### 7. Blocking poll en reader thread ✅ DONE

**Referencia Ghostty:** `ReadThread.threadMainPosix()` — poll bloqueante con fd de shutdown. Ghostty explícitamente NO usa io_uring para reads de PTY ("empirically slower").

- Reemplazar busy-poll `poll(timeout=0) + sleep(1ms)` por `poll([pty_fd, eventfd], -1)` bloqueante
- eventfd como mecanismo de wakeup para shutdown
- Cero CPU en idle (antes: 1000 wakeups/sec)
- **Archivo:** `crates/terminal-runtime/src/worker.rs`, `lib.rs`

### 8. Dirty tracking por celda, no por fila

**Referencia Ghostty:** Row-level dirty tracking que extiende bg colors inteligentemente.

Actualmente: `grid.dirty: Vec<bool>` marca por fila entera. Podria ser mas granular:

- Bitmask por fila para marcar celdas modificadas
- Solo regenerar instancias GPU para celdas cambiadas (no toda la fila)
- Reduce trabajo de CPU en `FrameBuilder::prepare_dirty()`
- **Archivo:** `crates/terminal-core/src/grid.rs`

---

## P3 — Bajo impacto, esfuerzo bajo

### 9. Arena allocator por frame

**Referencia Ghostty:** `ArenaAllocator` por frame, deallocation en bulk.

`FrameBuilder::prepare_full()` llama `Vec::clear()` y reconstruye vectores cada frame. Usar `bumpalo::Bump`:

- Allocar `BackgroundInstance` y `GlyphInstance` en arena
- Reset de arena = un puntero (no drop individual)
- **Archivo:** `crates/terminal-renderer/src/frame.rs`

### 10. Linear-corrected alpha blending

**Referencia Ghostty:** Shader con correccion de luminancia por pixel para eliminar dark fringing sin adelgazar texto.

- Modo `linear-corrected` en fragment shader
- Calcular peso de luminancia para el alpha blending
- Solo afecta calidad visual, no throughput
- **Archivo:** `crates/terminal-renderer/src/shader.wgsl`

### 11. Lookup tables precomputadas (unicode width, grapheme)

**Referencia Ghostty:** Tablas precomputadas compile-time. Unicode width 2.8x (ASCII) a 5x (UTF-8) mas rapido. Grapheme break detection ~8x.

- Reemplazar `unicode-width` crate con tabla trie propia
- Precomputar en build.rs o const fn
- **Archivo:** `crates/terminal-core/src/` (nuevo modulo)

---

## Features grandes (no optimizaciones puras)

### Scrollback buffer con PageList

**Referencia Ghostty:** Doubly-linked list de paginas mmap'd. Offset-based (clone = memcpy), pool de paginas precalentadas, page-reuse en pruning.

- Memoria virtual (mmap), no archivos en disco
- Limite configurable en bytes
- **Archivos nuevos:** `crates/terminal-core/src/page.rs`, `page_list.rs`

### Reflow de lineas al redimensionar

**Referencia Ghostty:** `ReflowCursor` lazy. Reconstruye lineas wrapped al cambiar columnas.

- Detectar lineas con flag `wrap_continuation`
- Al crecer columnas: unwrap
- Al reducir columnas: rewrap
- **Archivo:** `crates/terminal-core/src/grid.rs`

### Triple buffering de frames

**Referencia Ghostty:** Triple buffering en Metal, single en OpenGL.

- `wgpu` soporta multiple frames in-flight
- Aumentar `desired_maximum_frame_latency` de 2 a 3
- **Archivo:** `crates/terminal-renderer/src/gpu.rs`

---

## Resumen

| # | Optimizacion | Impacto | Esfuerzo | Estado |
|---|-------------|---------|----------|--------|
| 1 | Parser en reader thread | Alto | Medio | ✅ DONE |
| 2 | SIMD fast-path texto plano | Alto | Medio | ✅ DONE |
| 3 | CSI fast-path | Alto | Bajo-Medio | ✅ DONE |
| 4 | Cell compacto (style_id) | Alto | Bajo | ✅ DONE |
| 5 | Scroll O(1) via row pointers | Alto | Bajo-Medio | ✅ DONE |
| 6 | Atlas creciente | Medio | Bajo | Pending |
| 7 | Blocking poll reader | Medio | Bajo | ✅ DONE |
| 8 | Dirty tracking por celda | Medio | Medio | Pending |
| 9 | Arena allocator | Bajo | Bajo | Pending |
| 10 | Linear-corrected blending | Bajo | Bajo | Pending |
| 11 | Lookup tables precomputadas | Bajo | Medio | Pending |
