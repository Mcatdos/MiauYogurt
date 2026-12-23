# MiauYogurt: simulación en gráfica (GPU)

Instrucción para implementar la simulación en gráfica de MiauYogurt. Está escrita para quien lo haga
(una sesión de Claude o una persona): con este documento y el código fuente de MiauYogurt 0.6.1
debe bastar, sin repetir la evaluación.

---

## 1. Objetivo

Hornear las escenas pesadas en una PC con gráfica dedicada, más rápido y a más resolución que con
el procesador. El diseño es **híbrido**: la física de cada subpaso corre en la gráfica, y el
procesador hace en paralelo todo lo que pasa una vez por cuadro (mallar, preparar el siguiente
cuadro y guardar en disco).

El solver de procesador actual se queda como está: es la referencia para comparar y el respaldo
cuando no hay gráfica o la escena usa algo que todavía no está portado.

## 2. Máquinas de destino

| | Laptop (prepara escenas) | PC que hornea | Alternativa evaluada |
|---|---|---|---|
| Procesador | i5-10210U, 4 núcleos / 8 hilos | Xeon E5-2680 v4, 14 / 28 | i7-10700, 8 / 16 |
| RAM | 8 GB | 32 GB DDR4, 4 canales | según la tarjeta madre |
| Gráfica | Intel UHD integrada | **AMD RX 7600, 8 GB** | NVIDIA RTX 3060 **12 GB** |
| Sistema | CachyOS (Linux) | sin confirmar (probablemente Windows) | — |
| PCIe | — | 3.0; la RX 7600 usa ×8 (≈ 8 GB/s) | ×16 |

Consecuencias para el diseño:
- **Integradas:** la gráfica integrada de Intel no debe usar el modo GPU por defecto; ahí rinde
  igual o peor que el procesador.
- **Memoria de video:** con 8 GB caben unos cuantos millones de partículas, y con 12 GB como 50 %
  más. Hay que estimar la memoria **antes** de hornear y negarse con un mensaje claro si no cabe.
- **PCIe lento:** mover las partículas entre procesador y gráfica en cada subpaso arruina la
  ganancia. Las partículas viven en la gráfica todo el cuadro y bajan **una vez por cuadro**.

## 3. Restricciones del proyecto

- **Comandos de Linux siempre para fish:** sin heredocs `<<` ni `VAR=valor comando`; usar
  `set -x VAR valor` o `env VAR=valor comando`.
- **Windows desde Linux:** `build.fish` cruza con MinGW (`x86_64-pc-windows-gnu`). Sin MinGW se
  puede usar `cargo zigbuild`; para pyo3 hay que copiar `python3.dll.a` como `libpython3.a` y
  `python3.lib` en la carpeta de salida de `pyo3-ffi`. Si wgpu no cruza (por ejemplo con DirectX 12),
  avisar y dar un `build.bat` para "x64 Native Tools Command Prompt for VS" (cmd, no PowerShell).
- **Windows sin probar:** el zip de Windows del addon nunca se ha ejecutado en Windows. Antes de
  medir la GPU allá, confirmar que la versión de procesador carga y hornea.
- **Plataforma:** Blender 5.3, extensión con `blender_manifest.toml`, módulo nativo pyo3 abi3
  (Python 3.11).
- **Idioma:** textos de interfaz, mensajes y comentarios en español.
- **Versiones:** subir la del addon, la de `core/Cargo.toml` y `API` en `lib.rs` cuando cambie la
  interfaz con Python; actualizar `LEEME.md`.
- **Sin gráfica para desarrollar:** en el contenedor de desarrollo no hay gráfica. La corrección se
  prueba con un adaptador por software (Vulkan de Mesa: lavapipe/llvmpipe), comparando contra el
  procesador; la velocidad solo se puede medir en la PC real.

## 4. Código actual que hay que conocer

```
core/src/sim.rs        solver MLS-MPM: materiales, contactos, P2G/G2P, mezcla (≈2400 líneas)
core/src/mesh.rs       Surface: triángulos, BVH, distancia con signo exacta, Sdf rasterizado
core/src/fields.rs     campos de Geometry Nodes, rasterizados a la rejilla una vez por cuadro
core/src/foam.rs       espuma, rocío y burbujas
core/src/surface.rs    malla líquida (procesador, multihilo)
core/src/lib.rs        módulo pyo3: Solver, surface(), API = 6
core/examples/*.rs     escenas sin Blender: dam, slime, mix, coltest, ...
addon/__init__.py      interfaz, BakeRun (horneado en hilo), caché, mallado
```

Flujo de un cuadro (`Sim::step_frame`):
1. `build_colliders`, `prepare_movers`.
2. `build_dynamic`: colisionadores animados, interpolados **por subpaso** con `alpha`.
3. `emit`: fuentes.
4. Bucle de subpasos `substep(dt)`, con `dt` adaptativo por CFL.
5. `mix_pass`.
6. `step_foam`.

Casi todo el tiempo se va en `substep`:
- P2G con APIC/FLIP (`flip` por material, factor `dense` en zonas poco densas);
- actualización de rejilla, con gravedad y campos;
- G2P con plasticidad Herschel-Bulkley, actualización de `be` y `j`, y conservación de volumen
  (rejilla auxiliar de ocupación);
- contactos exactos por partícula contra la BVH (`contacts_at`): caras, aristas, esquinas de hasta
  tres planos, semillas del subpaso anterior, frontera espejo con plantilla de mínimos cuadrados,
  fricción de Coulomb, `stick` y "sostener" en superficies pegajosas.

La partícula (`Particle`) es grande: `x`, `v`, `c` (APIC), `be`, `j`, `mix: Vec4`, `mat`, `pure`, `id`
y tres contactos (`cn/cd/cv/cb`, `c2n/c2d`, `c3n/c3d`, `ctri`). En la gráfica solo debe ir lo que
hace falta en el subpaso.

---

## 5. Diseño

### 5.1 Tecnología
- **wgpu** con compute shaders en WGSL, sobre Vulkan (Linux) y DirectX 12 o Vulkan (Windows). Un
  solo código para AMD, NVIDIA e Intel. **No** CUDA ni HIP: obligarían a mantener dos versiones.
- Módulo `core/src/gpu/` detrás de una *feature* `gpu` de Cargo; sin ella todo compila igual que hoy.
- Adaptador con `PowerPreference::HighPerformance`; descartar `DeviceType::IntegratedGpu` y
  `Cpu` salvo que el usuario fuerce la GPU (o en las pruebas con lavapipe).
- Pedir los límites que se necesiten (`max_storage_buffer_binding_size`, `max_buffer_size`) y
  partir buffers si el adaptador no los da.

### 5.2 Qué corre en la gráfica, cada subpaso
1. **Limpiar rejilla** de los bloques activos.
2. **P2G:** masa y momento con APIC/FLIP, igual que el procesador.
3. **Rejilla:** pasar de momento a velocidad, gravedad, fuerzas y velocidad guía de los campos (la
   rejilla de campos se sube una vez por cuadro) y condiciones del dominio.
4. **Colisiones en la rejilla y en las partículas** (versión 1, ver 5.4).
5. **G2P:** velocidad, matriz APIC, plasticidad Herschel-Bulkley, `be`, `j`, conservación de volumen.
6. **Mezcla de fluidos** (`mix_pass`): es por partícula.
7. **Velocidad máxima** por reducción, para el siguiente `dt`. Leer **solo ese número** (4 bytes)
   y hacerlo de forma asíncrona, o fijar el `dt` de todo el cuadro con margen, para no frenar la
   gráfica esperando al procesador.

### 5.3 Problemas técnicos conocidos
- **No hay sumas atómicas de decimales en WGSL.** Para el P2G:
  - **Versión inicial:** punto fijo con `atomic<i32>`, con escala elegida a partir de la masa y la
    velocidad típicas de la escena y una comprobación de desbordamiento (si se acerca, reducir la
    escala y repetir el subpaso).
  - **Optimización:** ordenar partículas por bloque y acumular en memoria compartida del grupo de
    trabajo; así hay un solo atómico por nodo y bloque, con menos error y mucho más rápido.
- **Rejilla dispersa:** el procesador ya ordena por bloques (`sort_blocks`). En la gráfica, ordenar
  partículas por bloque cada N subpasos (conteo + prefijo + reparto, todo en la gráfica) y despachar
  solo los bloques activos. Mantener una tabla de bloques activos en la gráfica.
- **Memoria de video:** calcular bytes por partícula de la estructura reducida más la rejilla
  activa, buffers de ordenamiento y de lectura. Mostrar la estimación antes de hornear.
- **Precisión:** `f32`, como el procesador. El orden de las sumas cambia, así que el resultado no
  será idéntico: se compara por métricas (sección 7), no bit a bit.

### 5.4 Colisiones, versión 1
- **Colisionadores fijos:** se rasteriza un campo de distancia con signo **a resolución doble** de la
  de simulación (con la distancia exacta que ya calcula `mesh.rs`) y se sube una vez como textura 3D
  o buffer disperso. Con interpolación trilineal, la partícula se corrige contra ese campo.
- **Colisionadores rígidos animados:** el campo se calcula una vez en espacio local y en cada
  subpaso se mueve con la matriz interpolada entre las dos poses del cuadro (se suben 2 matrices
  por cuadro). Así no se re-rasteriza.
- **Colisionadores deformables:** el procesador rasteriza su campo para el cuadro siguiente
  mientras la gráfica simula el actual, y se sube una vez por cuadro (interpolar entre dos campos).
- **Se conservan:** deslizamiento y no-deslizamiento por adherencia, fricción de Coulomb y la
  velocidad de la superficie.

**Queda fuera de la versión 1** y se va por el procesador: contacto exacto por BVH, esquinas de
tres caras, frontera espejo con plantilla y "sostener" en superficies pegajosas. Se agrega a los
colisionadores una casilla **"Contacto exacto"**: si alguno la tiene marcada, esa simulación usa el
procesador y el panel lo dice.

### 5.5 Qué hace el procesador mientras (cadena de producción)
Mientras la gráfica simula el cuadro N+1, el procesador:
- malla y guarda el cuadro N (malla líquida y caché `MYG3`);
- prepara el cuadro N+2: poses de colisionadores, campos de los deformables, partículas nuevas de
  las fuentes y campos de Geometry Nodes;
- avanza la espuma con la velocidad de rejilla del cuadro (bajada una vez por cuadro). Es un
  efecto visual: no necesita cada subpaso.

Las partículas (solo `x`, `v`, `mix`, `id`) bajan **una vez por cuadro** a un buffer de lectura doble,
para no detener la gráfica. Lo que sube por cuadro es poco: matrices, partículas nuevas y campos.

### 5.6 Interfaz
- En *Simulación*: **"Dispositivo: Automático / Procesador / Gráfica"**. Automático usa la gráfica
  solo si hay una dedicada y la escena no pide nada que no esté portado.
- Mostrar el nombre de la gráfica detectada, su memoria y la memoria estimada de la escena.
- Si la gráfica falla al iniciar, avisar y usar el procesador. Si falla a media simulación,
  ofrecer seguir con el procesador desde el último cuadro guardado.
- El módulo pyo3 expone: lista de adaptadores, el elegido, memoria estimada, y el mismo `Solver`
  con un parámetro `device`.

---

## 6. Plan de trabajo

| Paso | Qué | Listo cuando |
|---|---|---|
| 1 | Esqueleto wgpu: elegir adaptador, buffers, un kernel de prueba, lavapipe en las pruebas | Corre con lavapipe en el contenedor |
| 2 | P2G + rejilla + G2P con gravedad, un material, dominio en caja, sin colisionadores | `dam` da lo mismo que el procesador (sección 7) |
| 3 | Todos los materiales (Herschel-Bulkley, elasticidad, FLIP/APIC, conservación de volumen) | `slime` y `slump` igual que el procesador |
| 4 | Rejilla dispersa y ordenamiento por bloques en la gráfica | Mismo resultado, menos memoria |
| 5 | Colisiones v1 (campo a doble resolución, rígidos y deformables) | Pruebas de colisión de la sección 7 |
| 6 | Mezcla de fluidos y campos | `mix` y pruebas de campos de Blender |
| 7 | Cadena de producción con el procesador y lectura asíncrona | El procesador malla mientras la gráfica simula |
| 8 | Interfaz, estimación de memoria, respaldo al procesador | Pruebas `t1`–`t5` de Blender pasan con los dos dispositivos |
| 9 | P2G con memoria compartida (optimización) | Más rápido sin cambiar el resultado |
| 10 | Medir en la PC real con la RX 7600 | Ver criterio en la sección 7 |

Después, en otra entrega: **contactos exactos en la gráfica**. Consiste en portar
`Surface::closest_from` a WGSL: BVH plana en un buffer, recorrido sin recursión con pila corta,
semilla del subpaso anterior y corrección por pseudo-normales. Con eso, "Contacto exacto" ya no
obliga a usar el procesador. Espuma en la gráfica y malla en la gráfica **solo** si las mediciones
muestran que el procesador se vuelve el cuello de botella.

---

## 7. Pruebas y criterios

**Comparación con el procesador** (lavapipe en el contenedor, la gráfica real en la PC):
- Ejemplos `dam`, `slime`, `slump`, `mix`, `coltest`, en los dos dispositivos.
- Cada 10 cuadros se compara:
  - centro de masa;
  - altura máxima;
  - volumen ocupado;
  - velocidad media;
  - partículas fuera del dominio.
- Diferencias de pocos por ciento.

**Colisiones:**
- Distancia de reposo a una cara: hoy da 0.25 celdas exactas con el procesador. Con el campo a
  doble resolución debe quedar en 0.25 ± 0.1 celdas, a resolución 32 y 64.
- Borde de un plano: el material cae en el borde, sin "repisa" invisible de más de media celda.
- Vaso de paredes delgadas con agua: aquí la versión 1 puede tener fugas. Si las tiene, esa escena
  debe pedir "Contacto exacto" (y documentarlo).
- Paleta delgada animada empujando material: lo arrastra sin dejarlo atrás.

**Blender:** pruebas `tests/t1`–`t5` con "Procesador" y con "Gráfica".

**En la PC con la RX 7600** (lo mide el usuario):
- tiempo por cuadro con procesador y con gráfica, en la escena del slime sobre la Suzanne a
  resolución final;
- memoria de video usada contra la estimada.

**Vale la pena si** la escena del slime hornea **al menos 3 veces más rápido** que en el Xeon de esa
misma PC, se ve como en el procesador y nunca se queda sin memoria sin avisar antes. La estimación
por especificaciones es de 5–10×; 3× es el mínimo aceptable.

## 8. Entregas

Cada entrega lleva:
- los zips de Linux y Windows y el zip de código;
- `LEEME.md` con lo que cambió, lo que se probó y lo que **no** se pudo probar: velocidad real en la
  gráfica, todo lo de Windows y DirectX 12;
- versión del addon: 0.8.0 para el núcleo en gráfica y 0.9.0 para los contactos exactos en gráfica.

## 9. Lo que no hay que hacer

- No partir cada subpaso entre procesador y gráfica: el viaje por PCIe cuesta más que el cálculo.
- No activar la gráfica por defecto en integradas Intel.
- No reescribir ni quitar el solver de procesador.
- No prometer velocidades sin medirlas en la máquina real: todas las cifras de este documento son
  estimaciones por especificaciones.
