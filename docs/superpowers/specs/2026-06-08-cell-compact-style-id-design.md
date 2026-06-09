# Cell compacto con style_id — Design

## Objective

Reducir `Cell` de 16 bytes a 8 bytes extrayendo colores y atributos a una
tabla de estilos deduplicada con ref-counting, siguiendo el diseño de Ghostty.

Como paso complementario, cambiar `Grid` de `Vec<Cell>` plano a `Vec<Row>` con
filas independientes para habilitar scroll O(1) en optimización posterior (#5).

## Reference

Ghostty `src/terminal/page.zig`, `src/terminal/style.zig`,
`src/terminal/ref_counted_set.zig`.

---

## Data structures

### Cell (8 bytes, desde 16)

```rust
#[derive(Clone, Debug, Default)]
pub struct Cell {
    pub character: char,   // 4 bytes — u32
    pub style_id: u16,     // 2 bytes — índice a StyleTable (0 = default)
    pub flags: u8,         // 1 byte — dirty, wide, wide_spacer_head, wide_spacer_tail
}
// Layout: char(4) + u16(2) + u8(1) + padding(1) = 8 bytes
// 50% reduction from current 16 bytes
```

`style_id = 0` siempre es el estilo default (fg=Default, bg=Default, attrs=0).
Zero-init produce celdas default naturalmente, igual que Ghostty.

### Style

```rust
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Style {
    pub foreground: Color,     // 4 bytes (enum: Default | Indexed(u8) | Rgb(u8,u8,u8))
    pub background: Color,     // 4 bytes
    pub attributes: Attributes, // 1 byte (bitflags: BOLD, ITALIC, UNDERLINE, INVERSE, etc.)
}
// ~12 bytes total con padding
```

Hashing: XOR-fold a u64 como Ghostty (pack en 128 bits, XOR de los dos u64).

### StyleTable (RefCountedSet)

Tabla hash con open addressing, Robin Hood hashing, y ref-counting.

```rust
pub struct StyleTable {
    entries: Vec<StyleEntry>,  // crece dinámicamente; indexado por style_id
    table: Vec<u16>,           // open-addressed hash table, tamaño = power of 2
    mask: usize,               // table.len() - 1
    free_ids: Vec<u16>,        // IDs liberados para reutilizar
    dead_count: usize,         // entries con ref_count = 0 aún no reclamadas
}

struct StyleEntry {
    style: Style,
    ref_count: u16,
    bucket: usize,   // índice en `table` (para Robin Hood)
    psl: u8,         // probe sequence length
}
```

Operaciones:

| Método | Descripción |
|--------|-------------|
| `lookup_or_insert(style) -> u16` | Busca o inserta estilo; incrementa ref_count |
| `use_(id)` | Incrementa ref_count de un estilo existente |
| `release(id)` | Decrementa ref_count; si llega a 0 marca como "dead" |
| `get(id) -> &Style` | Acceso por índice, sin tocar refs |
| `default_id() -> u16` | Siempre 0 |

#### Robin Hood insertion con prioridad de ref-count

Durante inserción, si el slot está ocupado, se comparan los PSL. El ítem con
PSL menor se queda; el otro se desplaza. Pero si un ítem tiene mayor ref_count,
se prefiere mantenerlo en su bucket (menor probe length para estilos frecuentes).

#### Dead item reclamation

Items con `ref_count = 0` se quedan en la tabla como "dead". Su bucket puede
ser reclamado por una inserción futura. El `id` va a `free_ids` para
reutilización.

#### Rehash

Cuando `free_ids` está vacío y >10% de entries están dead, hacer rehash (crecer
tabla al doble, reinsertar solo entradas vivas, reciclar IDs de dead en
`free_ids`).

### Row

```rust
pub struct Row {
    pub cells: Vec<Cell>,
    pub styled: bool,  // fast-path flag: true si alguna celda tuvo style_id != 0
}
```

`styled` se pone `true` la primera vez que una celda de la fila recibe
`style_id != 0`. Se limpia a `false` solo en erase completo de la fila. Es
false-positive safe (nunca false negative). Permite que operaciones de erase
salten el `release()` por celda en filas nunca estilizadas (~4x faster).

### Grid

```rust
pub struct Grid {
    pub rows: Vec<Row>,
    pub cols: usize,
    pub dirty: Vec<bool>,  // row-granular (se mantiene igual)
}
```

### Screen

Nuevo struct que agrupa Grid + StyleTable:

```rust
pub struct Screen {
    pub grid: Grid,
    pub styles: StyleTable,
}
```

Cada `Screen` tiene su propia `StyleTable` (como Ghostty: per-page StyleSet).

`Terminal` tiene `screen: Screen` para el grid normal y `alt_screen: Option<Screen>`
para el alternate screen (ej: vim, neovim). Al hacer swap entre screens,
`current_style` debe re-insertarse en la StyleTable del screen destino.

### Drop y ref-counting

`Cell` y `Row` **no** implementan `Drop`. Los ref-counts se manejan
explícitamente en las operaciones de mutación de grid. Cuando un `Grid` es
deallocado, sus celdas se liberan sin tocar la `StyleTable`. El caller es
responsable de llamar `release()` sobre las celdas antes de descartar un grid.

`style_id = 0` (default) nunca se ref-countea: `use_(0)` y `release(0)` son
no-ops.

---

## Hot paths

### put_char_fast (escritura de carácter)

```rust
fn put_char_fast(&mut self, c: char) {
    self.wrap_if_needed();
    let row = self.cursor.row;
    let col = self.cursor.col;
    let cell = &mut self.screen.grid.rows[row].cells[col];
    cell.character = c;
    if cell.style_id != self.current_style_id {
        self.screen.styles.release(cell.style_id);
        self.screen.styles.use_(self.current_style_id);
        cell.style_id = self.current_style_id;
        self.screen.grid.rows[row].styled = true;
    }
    self.screen.grid.dirty[row] = true;
    // advance cursor...
}
```

Caso común (texto monocromo sin SGR): `style_id` no cambia, solo se escribe
`char` y se avanza cursor. Sin clones de Color, sin releases.

### SGR (cambio de estilo)

`Terminal.current_style: Style` reemplaza `Terminal.current_cell` como "pen".

```rust
fn sgr_apply_impl(&mut self, params: &[i64]) {
    // Modifica self.current_style (fg, bg, attrs) igual que hoy modifica current_cell
    // ...
    // Al final, lookup/insert para actualizar current_style_id:
    self.current_style_id = self.screen.styles.lookup_or_insert(self.current_style.clone());
}
```

### Erase (CSI J, CSI K)

```rust
fn erase_line_impl(&mut self, from_col: usize, to_col: usize) {
    let row = self.cursor.row;
    let r = &mut self.screen.grid.rows[row];
    if r.styled {
        for col in from_col..to_col {
            self.screen.styles.release(r.cells[col].style_id);
            r.cells[col] = Cell::default();
        }
    } else {
        // Fast path: zero sin release
        r.cells[col..to_col].fill(Cell::default());
    }
    self.screen.grid.dirty[row] = true;
}
```

### Scroll (se mantiene O(rows*cols) por ahora)

El cambio a filas independientes (`Vec<Row>`) es base para #5 (scroll O(1)),
pero en esta optimización el scroll sigue copiando celdas. Se implementará
scroll O(1) en optimización separada.

### Alternate screen (CSI ? 1049 h/l)

```rust
fn enter_alternate_screen(&mut self) {
    if self.alt_screen.is_some() { return; }
    // Release refs del screen actual (sera descartado temporalmente)
    self.release_screen_cells(&self.screen);
    // Crear screen fresco y swappear
    let fresh = Screen::new(rows, cols);
    let old_screen = std::mem::replace(&mut self.screen, fresh);
    // Re-insertar current_style en el nuevo screen (fresh)
    self.current_style_id = self.screen.styles.lookup_or_insert(self.current_style.clone());
    *self.alt_screen = Some(old_screen);
    // reset cursor...
}

fn leave_alternate_screen(&mut self) {
    if let Some(alt) = self.alt_screen.take() {
        // Release refs del screen actual (alt screen, sera descartado)
        self.release_screen_cells(&self.screen);
        // Recuperar screen normal
        self.screen = alt;
        // Re-insertar current_style en el screen restaurado
        self.current_style_id = self.screen.styles.lookup_or_insert(self.current_style.clone());
        // restore cursor...
    }
}
```

### Resize

El resize crea un nuevo `Grid` con las nuevas dimensiones. Las celdas
solapadas se clonan (sin tocar refs). Luego se hace `use_()` por cada celda
nueva y `release()` por cada celda vieja — neto cero en la region solapada,
liberando correctamente celdas truncadas.

```rust
fn resize(&mut self, new_rows: usize, new_cols: usize) {
    let old_rows = self.screen.grid.rows.len();
    let old_cols = self.screen.grid.cols;
    let mut new_rows_vec = Vec::with_capacity(new_rows);

    for r in 0..min(old_rows, new_rows) {
        let mut new_row = Row::new(new_cols);
        for c in 0..min(old_cols, new_cols) {
            let cell = self.screen.grid.rows[r].cells[c].clone();
            self.screen.styles.use_(cell.style_id); // nueva referencia
            new_row.cells[c] = cell;
        }
        new_rows_vec.push(new_row);
    }

    // Release todas las celdas viejas (balancea use_ en overlap, libera truncadas)
    for r in 0..old_rows {
        let row = &self.screen.grid.rows[r];
        if row.styled {
            for cell in &row.cells {
                self.screen.styles.release(cell.style_id);
            }
        }
    }

    // Reemplazar grid
    self.screen.grid.rows = new_rows_vec;
    self.screen.grid.cols = new_cols;
    self.screen.grid.dirty = vec![true; new_rows];
    // ...
}
```

`Cell::clone()` no toca ref_counts. El balance `use_`/`release` mantiene los
ref-counts correctos sin leaks.

### Renderer (frame.rs)

```rust
fn resolve_cell_colors(cell: &Cell, styles: &StyleTable) -> ResolvedColors {
    let style = styles.get(cell.style_id); // style_id=0 → default (fg=Default, bg=Default, attrs=0)
    // resolver foreground, background, inverse como hoy
}
```

El renderer recibe `&StyleTable` junto con el `&Grid` (vía `Screen`).

---

## Files affected

| File | Change |
|------|--------|
| `crates/terminal-core/src/cell.rs` | Rediseñar Cell: quitar Color/Attributes, agregar style_id + flags |
| `crates/terminal-core/src/style.rs` | Nuevo: Style, StyleTable, RefCountedSet |
| `crates/terminal-core/src/grid.rs` | Rediseñar Grid: Vec<Cell> → Vec<Row>, agregar Row.styled |
| `crates/terminal-core/src/screen.rs` | Nuevo: Screen { grid, styles } |
| `crates/terminal-core/src/terminal.rs` | current_cell → current_style + current_style_id; migrar hot paths |
| `crates/terminal-core/src/performer.rs` | Adaptar a StyleTable + style_id |
| `crates/terminal-core/src/lib.rs` | Exportar nuevos módulos |
| `crates/terminal-renderer/src/frame.rs` | Renderer usa StyleTable para resolver colores |
| Any test files referencing Cell/Grid | Actualizar tests |

---

## Migration strategy

Una sola rama, un solo commit. No hay estado intermedio compatible porque
Cell cambia completamente su layout. Pasos:

1. Crear `style.rs` con `Style`, `StyleTable` (sin dependencia de Cell/Grid)
2. Reescribir `cell.rs` con nueva definición de `Cell`
3. Reescribir `grid.rs` con `Vec<Row>` y `Row.styled`
4. Crear `screen.rs` con `Screen { grid, styles }`
5. Migrar `terminal.rs`: `current_cell` → `current_style` + `current_style_id`,
   actualizar `put_char_fast`, `dispatch_csi_fast`, `process_plain_text`,
   erase, scroll, resize
6. Migrar `performer.rs`
7. Migrar renderer (`frame.rs`)
8. Actualizar tests
9. `cargo test` + benchmark `mixed_output`

---

## Expected impact

- **Cell size**: 16B → 8B (50% reduction)
- **Grid memory**: misma reducción proporcional (~50% menos RAM para grid)
- **put_char_fast**: elimina 2 `Color::clone()` + 1 copy de Attributes por carácter
  en el caso común (mismo estilo). Solo incurre en lookup/release cuando cambia SGR.
- **Erase en filas no estilizadas**: ~4x más rápido (skip completo de release)
- **Cache locality**: menor footprint mejora L1/L2 cache hit rate
- **Base para #5**: filas independientes listas para scroll O(1)
