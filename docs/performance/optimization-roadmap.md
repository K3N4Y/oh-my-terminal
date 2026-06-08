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

### 4. Cell mas compacto (style_id)

**Referencia Ghostty:** `style_id: u16` en vez de `Attributes` completos por celda. Styles deduplicados con ref-counting.

Cada `Cell` actual ocupa ~40+ bytes (char 4B + Color 12B x2 + Attributes 1B + padding). Reducir a ~16B o menos:

```rust
struct Cell {
    character: char,       // 4 bytes
    style_id: u16,         // 2 bytes (indice a tabla de estilos)
    flags: u8,             // 1 byte (dirty, wide, etc)
}
```

- Tabla de estilos: `Vec<Style>` con foreground, background, attributes
- Deduplicacion al escribir: buscar o insertar style en la tabla
- **Archivos:** `crates/terminal-core/src/cell.rs`, `grid.rs`

### 5. Scroll via intercambio de filas (row pointers)

`scroll_up()` actualmente copia `(rows-1) * cols` celdas una por una. Cambiar `Grid.cells` de `Vec<Cell>` a `Vec<Vec<Cell>>` por filas o usar ring buffer de punteros de fila:

- Scroll up = `rows.swap(0, rows-1)` + clear row 0 + rotate indices
- O(1) en vez de O(rows * cols)
- **Archivo:** `crates/terminal-core/src/grid.rs`

### 6. Atlas de fuente creciente (growable)

**Referencia Ghostty:** Algoritmo "Thousand Ways to Pack the Bin" (Jylanki). Atlas crece cuando se llena: realloc + copy.

Atlas actual: fijo 1024x1024, shelf allocator. Si se llena, glitchea.

- Detectar `AtlasFull`, redimensionar a 2048x2048 o 4096x4096
- Copiar datos existentes, actualizar coordenadas UV de glyphs cacheados
- **Archivo:** `crates/terminal-font/src/atlas.rs`

---

## P2 — Impacto medio, esfuerzo medio-alto

### 7. io_uring en reader thread

**Referencia Ghostty:** `libxev` proactor con io_uring en Linux. Zero syscalls por I/O, submission queue polling.

- Reemplazar `poll() + read()` con `io_uring` (crate `io-uring` o `tokio-uring`)
- Soportar `epoll` como fallback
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
| 4 | Cell compacto (style_id) | Alto | Bajo | Pending |
| 5 | Scroll O(1) via row pointers | Alto | Bajo-Medio | Pending |
| 6 | Atlas creciente | Medio | Bajo | Pending |
| 7 | io_uring | Medio | Alto | Pending |
| 8 | Dirty tracking por celda | Medio | Medio | Pending |
| 9 | Arena allocator | Bajo | Bajo | Pending |
| 10 | Linear-corrected blending | Bajo | Bajo | Pending |
| 11 | Lookup tables precomputadas | Bajo | Medio | Pending |
