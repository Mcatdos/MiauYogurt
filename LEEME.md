# MiauYogurt 0.10.0

Solver MPM (Rust) para Blender 5.3: yogurt y cremas (Herschel-Bulkley), líquidos, agua con
espuma, slime y varios fluidos distintos que se mezclan. Colisiones exactas con las mallas
y control desde Geometry Nodes.

## Instalar
Blender → Editar → Preferencias → Extensiones → flecha arriba a la derecha → *Instalar desde disco*
y elegir el zip de tu sistema (`linux-x64` o `windows-x64`). Si ya tenías una versión anterior,
**cierra y vuelve a abrir Blender** después de instalar (el solver viejo se queda cargado).

## Actualizar
Desde la 0.10.0 el addon se actualiza solo: al abrir Blender busca en este repositorio si hay una
versión nueva, la baja, comprueba tamaño y SHA-256, prueba que el solver cargue en tu equipo y la
instala. Se usa desde el siguiente arranque de Blender. No instala nada mientras horneas o
renderizas, y si algo falla se queda la versión que tenías.
- Necesita *Preferencias → Sistema → Red → Permitir acceso en línea* (Blender lo trae apagado).
- A mano: panel *MiauYogurt → Actualizaciones → Buscar actualizaciones*. Ahí mismo se apaga lo automático.
- De la 0.9.0 o anterior a esta hay que instalar el zip una vez: esas no traen actualizador.

## Compilar (CachyOS, shell fish)
    sudo pacman -S --needed rustup mingw-w64-gcc python
    rustup default stable
    rustup target add x86_64-pc-windows-gnu
    ./build.fish            # deja los dos zip en dist/
    ./build.fish publicar   # además deja release/ listo para subir

Para publicar una versión: subir el número en `core/Cargo.toml` y `addon/blender_manifest.toml`,
correr `./build.fish publicar` y subir `release/` completa **en un solo commit** (el actualizador lee
`release/manifest.json` y el zip del mismo commit). En Windows: `build.bat`.

Pruebas: `cd core; cargo test --release`

## 0.10.0: auditoría completa y actualizador
**Simulación**
- Los grifos (fuentes de flujo) echaban ~20 % más líquido del debido desde la 0.9.0. Ahora sale
  el volumen que corresponde a su velocidad y tamaño (medido: 1.01 del ideal; antes, 1.20).
  **Un chorro horneado antes se verá algo más delgado**; si lo quieres como estaba, agranda la fuente.
- Un grifo con el objeto escalado (sin *Aplicar escala*) emitía fuera de su propia malla.
- Una fuente animada que se encogía metía todas sus partículas en el hueco que quedaba y el fluido
  explotaba; con escala 0 las ponía todas en un punto.
- Con el solver SPH, las fuentes con caras alineadas perdían una capa diagonal de partículas.
- Una partícula con valores rotos ya no contagia al resto del fluido.
- Un colisionador deformable que se queda sin caras deja de chocar (antes se quedaba el último).
- *Hilos* se aplicaba una sola vez por sesión de Blender; ahora vale en cada horneado.

**Que no se cierre Blender ni se pierda trabajo**
- Un fallo interno del solver cerraba Blender entero. Ahora sale como mensaje de error.
- Si la simulación no cabe en la memoria, avisa antes de empezar en vez de dejar que el sistema
  mate a Blender.
- Deshacer, cambiar de escena, de carpeta o de rango a mitad del horneado ya no lo rompe ni
  manda cuadros a otro sitio. Abrir otro archivo lo detiene bien.
- No se puede hornear y mallar a la vez (el horneado borraba lo que se estaba mallando).
- Si falla la malla de un cuadro, la simulación sigue.
- *Borrar caché* pide confirmación, y ahora borra también las mallas (se quedaban ocupando disco).
- Cachés dañadas o a medias se rehacen en vez de cargarse.

**Lo demás**
- Borrar de la escena el objeto de resultado lo dejaba perdido para siempre: ahora vuelve al hornear.
- Preparar un horneado con objetos animados recargaba y mallaba la caché vieja en cada cuadro.
- La malla del último cuadro ya no congela la ventana.
- En un archivo sin guardar, la caché iba a la carpeta desde donde se abrió Blender; ahora va a la
  temporal, con aviso.
- Avisos claros para dominio borrado o plano, fuente vacía, enorme o fuera del dominio, y carpeta
  sin permiso. Si hay error, la línea de tiempo vuelve a donde estaba.
- `bpy.ops.miauyogurt.bake()` y `build_meshes()` funcionan sin interfaz (`blender -b`).
- `build.bat` deja un zip instalable.

## 0.9.0: que el líquido se vea menos falso
- **Gotas finas** (*Mallado → Gotas finas*, 6 por defecto): los grupos sueltos de hasta 6
  partículas ya no se mallan; cada partícula se parte en *Gotitas por partícula* (4) gotitas
  con el mismo volumen total, puestas en un patrón fijo alineado con su velocidad (no tiemblan).
  Salen como puntos esféricos con el material del fluido (Cycles y EEVEE los dibujan como
  esferas) y llevan `velocity` para el motion blur. Con separación de 3.9 mm pasan de ~2.8 mm de
  radio a 1.5 mm. Sirve con los dos malladores.
- **Rocío de la espuma como gotas de agua:** el rocío tiene su propio radio (0.8 mm, de 0.5 a 1.5
  veces al azar) y el material del agua; la espuma y las burbujas siguen blancas.
- **Suavizado en el tiempo** (*Mallado*, 0.5): antes de mallar, cada partícula se mezcla con
  donde la ponía el cuadro anterior (posición + velocidad). Solo corrige temblores de menos de
  media separación, así que la superficie deja de "hervir" sin retrasar el movimiento.
- **Emisión sin red visible:** el MPM coloca cada partícula en cualquier punto de su subcelda
  (antes, ±¼ de separación), y las fuentes de flujo cambian esa posición en cada tanda (antes
  rellenaban siempre el mismo punto y el chorro salía en "hilos").
- **Ruido** (*Material*, 0.05): desorden en la velocidad de lo emitido; rompe la simetría
  perfecta.
- **Remolinos** (*Material*, 0.25): confinamiento de vorticidad en la rejilla. El efecto es
  sutil: el MPM amortigua mucho y en las pruebas casi no cambia los números; se nota más en
  agua que corre. En cremas espesas no hace nada.
- **La tensión superficial ya existía** (preset Agua: 0.07 N/m); no cambió.
- Lo que no resuelve: cuando el agua se extiende en una capa más delgada que una partícula,
  las partículas se separan en filas y la malla muestra rayas (se ve en el chorro de prueba).
  Es un límite de resolución; arreglarlo bien necesita sembrar partículas en las láminas.

## 0.8.0
- **Mallador alterno: splashsurf** (*Mallado → Método → splashsurf*). Es la librería
  `splashsurf_lib` 0.14.1 (MIT) dentro del módulo nativo: densidad SPH en una rejilla dispersa,
  marching cubes y el posproceso que recomienda su programa (limpieza de triángulos de marching
  cubes, quitar "percebes", pesos de suavizado según las vecinas y suavizado laplaciano).
  Ajustes: longitud de suavizado, tamaño de cubo, umbral, suavizado y "Proteger gotas".
  Recalibrado para partículas MPM: el radio de partícula sale del volumen de cada una y el
  umbral por defecto es 0.5 (con el 0.6 de splashsurf la malla perdía ~8 % de volumen).
  Además: se quitan las burbujas internas que deja dentro del fluido, y el color se interpola
  normalizado (sin eso salía manchado). Comparte la caché de mallas y "Mallar al hornear" con
  la malla líquida.
- **Arreglo en la malla líquida:** desde la 0.6.0 las gotas sueltas salían casi invisibles
  (0.4 mm de radio en vez de ~2.4 mm con separación de 3.9 mm). Ahora una gota de una partícula
  tiene el volumen de esa partícula. Las mallas guardadas de la 0.6 se rehacen solas.
- **Solver alterno: SPH con salva** (*Horneado → Solver → SPH (salva)*). Es `salva3d` 0.11
  (Dimforge, Apache-2.0): presión e incompresibilidad con DFSPH y paredes con partículas de
  frontera. MiauYogurt le pone encima lo que necesita una escena de Blender:
  - viscosidad Herschel-Bulkley por partícula (umbral + ley de potencia), implícita, porque las
    de salva son newtonianas: el yogurt y la lava se espesan como en el MPM;
  - frontera muestreada en los colisionadores fijos, los animados (cada subpaso, con su
    velocidad) y las caras del dominio cerca del fluido;
  - después de cada paso, las colisiones exactas contra las mallas (las del MPM), con
    protección para que nada atraviese una lámina;
  - tensión superficial de Akinci si el material la pide;
  - fuentes, campos de Geometry Nodes, mezcla de fluidos (un fluido de salva por material) y
    espuma (al final de cada cuadro las partículas se pasan a la rejilla y la espuma corre igual).

  Lo que se midió y hubo que corregir: salva le da a cada partícula 80 % de su celda y el
  agua se comprimía 20 % (ahora cada partícula ocupa lo mismo que en el MPM); con partículas
  colocadas con desorden o a menos de una separación de la frontera, o con pasos largos, el
  agua salía disparada por las esquinas (ahora las fuentes usan red exacta, la frontera de los
  sólidos va media separación detrás de la cara y el paso tiene un tope de 0.1·√(d/g)).

  Diferencias con el MPM: sin elasticidad (el slime elástico no rebota) y sin "conservar
  volumen" (DFSPH ya es incompresible); sobre láminas delgadas el fluido queda a una separación
  de la cara en vez de media; al arrancar, unas pocas partículas pueden saltar en las esquinas
  de un recipiente. Es mucho más lento y un fluido con umbral (slime, yogurt) aguanta menos:

  | Prueba (2 núcleos) | MPM | SPH (salva) |
  |---|---|---|
  | Rotura de presa, 9 000 partículas, 48 cuadros | 17 s | 131 s |
  | Cubeta con agua, lava, campo y espuma, 28 000 partículas, 12 cuadros | 13 s | 345 s |
  | Slime sobre la Suzanne, 33 000 partículas, 60 cuadros | 31 s | 605 s |
  | Partículas sobre la cabeza al cuadro 60 | 19 969 | 8 489 (el resto escurre al piso) |
  | Fuera de la cubeta | 0 | 4 de 28 305 |

  Sirve para agua y líquidos que corren; para el yogurt y el slime el MPM sigue siendo mejor.
- **pravash no se integró.** Se probó la versión 1.2.0 (la 1.3.0 pide Rust 1.99): su MPM es
  solo 2D y sus tres solvers SPH (DFSPH, PCISPH y el clásico) no sostienen un bloque de agua en
  reposo en 3D (se aplasta o explota en menos de medio segundo, sin código de MiauYogurt de por
  medio).

## 0.7.0
- Mallador alterno splashsurf y arreglo de las gotas de la malla líquida (detalles arriba).

## 0.6.1
- Una fuente que animas después de marcarla como Fuente ya se trata como animada (antes se
  quedaba como fija y, si en el primer cuadro estaba fuera del dominio o con escala 0, salía
  "No hay fuentes con volumen").
- Una fuente animada se llena en su primer cuadro de emisión en que está entera dentro del
  dominio y tiene tamaño (sirve para una bola que entra volando o que aparece escalando).
- Si una fuente no da partículas, el error dice cuál y por qué: muy chica para la resolución
  (con su tamaño y la separación de partículas), fuera del dominio, o malla abierta. Si da
  menos de 30, avisa.

## Qué cambió en 0.6.0: malla líquida

El mallado final se hacía con nodos fundiendo una esfera por partícula en vóxeles; con vóxeles
finos se notaban los bultos de cada partícula (por eso la malla rápida parecía mejor). Ahora hay
un mallador propio en el solver, método **Líquida** (*Mallado → Método*), que es el de por defecto:

- **Núcleos anisotrópicos** (Yu & Turk): cada partícula mira cómo están repartidas sus vecinas. En
  el interior su núcleo es una esfera; en la superficie, en láminas y en chorros se aplana y se
  alinea con ellos. La superficie sale lisa y las capas delgadas no engordan.
- Antes de mallar, cada partícula se acerca a la media de sus vecinas (quita el ruido).
- Superficie con *surface nets* (mallas de cuadros limpias) y suavizado de Taubin (alisa sin encoger).
- El umbral se calibra solo para que la superficie quede donde termina el volumen real del fluido:
  no engorda ni adelgaza (esfera de prueba: 99.6 % del volumen), y sigue tocando las caras.
- Las gotas sueltas quedan del tamaño de su volumen en vez de inflarse.
- La malla trae `velocity` (motion blur) y `miau_color`.

Cada cuadro mallado se guarda junto a la caché (carpetas `surf` y `surf_fast`), así que se calcula
una sola vez. Con **Mallar al hornear** (activado) el horneado final deja las mallas hechas; para
una caché que ya tenías, **Generar mallas**. Si cambias un ajuste, los cuadros se rehacen solos al
mostrarlos. En la vista 3D, *Malla rápida* usa vóxeles más grandes y *Puntos* no malla; el render
siempre sale con la malla líquida completa.

| Ajuste | Qué hace |
|---|---|
| Fusión | Alcance de cada partícula. Más = más liso y redondeado; menos = más detalle y más grumos |
| Detalle | Vóxeles por separación de partícula (2 suele bastar; 3 para primeros planos) |
| Estirar núcleos | 0 = esferas como antes; 1 = lo más líquido |
| Estiramiento máximo | Qué tan finas y continuas pueden ser láminas y chorros |
| Suavizar partículas | Quita el ruido de la superficie antes de mallar |
| Grosor | Mueve la superficie hacia fuera o hacia dentro, en separaciones |
| Pulido | Pasadas de suavizado de la malla |

El método **Vóxeles** sigue disponible (sus ajustes se ven al elegirlo). `miau_mezcla` e `id` solo
salen en la malla de vóxeles y en los puntos.

Tiempo: unos 0.3 s por cuadro con 33 000 partículas y unos 3 s con 270 000 en una máquina de 2
núcleos; en 4 núcleos, más o menos la mitad.

## Qué cambió en 0.5.0

### Colisiones con mallas (rehechas)
- Cada partícula choca con **los triángulos de verdad** (punto más cercano exacto), no con un
  campo de distancia interpolado en la rejilla. El material reposa a un cuarto de celda de la
  cara (medio hueco entre partículas), sea cual sea la resolución y aunque la cara no coincida
  con la rejilla. Antes flotaba entre 0 y 1 celda según dónde cayera la cara, y en la vista
  previa la celda es el doble.
- **Bordes**: el material cae por el borde de una mesa justo en el borde. Antes un plano dejaba
  una "repisa" invisible de 2-3 celdas más allá de su borde.
- **Paredes delgadas**: un vaso con paredes más finas que una celda, o hecho de láminas sin
  grosor, ya no deja pasar ni agua. El fluido de un lado no "siente" al del otro.
- *Superficie delgada* ahora significa **lámina de dos lados**: se puede mojar por las dos
  caras. Las mallas cerradas tienen dentro y fuera. Si el fluido va DENTRO de una malla cerrada
  (una botella de una sola pared), márcala como superficie delgada.
- Un objeto animado que aprieta material contra una pared fija ya no lo empuja a través de ella.
- *Avanzado → Separación de contacto*: súbela si la malla del fluido asoma por detrás de un
  objeto transparente o muy fino.

Si una escena tuya dependía de que el yogurt quedara separado de la pared, ahora quedará pegado.
La velocidad a la que escurre por una pared se mantuvo igual que en 0.4.0 con los mismos valores.

### Agua
Presets **Agua** y **Agua de mar**. Activan solos:
- *Viveza*: las salpicaduras y las olas duran más (0 = amortiguado como una crema).
- *Conservar volumen* (panel "Agua, espuma y mezcla"): el agua no engorda al revolverse ni se
  apelmaza contra las paredes, y las gotas sueltas se juntan al chocar en vez de rebotar.
- *Amortiguar impactos* bajo, para que salpique.

**Espuma**: rocío, espuma y burbujas donde el agua rompe o atrapa aire. Sale como un segundo
objeto de puntos ("MiauYogurt Espuma") con su material. Las velocidades mínima y plena dependen
del tamaño de la escena: en una cubeta de 30 cm, 0.2 y 1 m/s; en una ola de varios metros, los
valores por defecto.

### Slime
Presets **Slime**, **Moco** y **Slime elástico**. Lo que los hace fluir es la *Relajación*
(tiempo en que sueltan la tensión elástica), no la viscosidad K, que va alta a propósito:
- más *Elasticidad* y más *Relajación* → aguanta más la forma, cuelga más tiempo;
- menos de las dos → se estira en hilos y gotea (Moco).
Las superficies pegajosas retienen la capa que las toca: al tirar, el material se estira o se
rompe más allá y deja película.

### Varios fluidos que se mezclan
En una fuente, marca **Material propio**: elige su preset, densidad y color. Caben 4 fluidos
distintos por simulación (contando el de la escena). Comparten dominio: se empujan y se
arrastran, el más denso se hunde, y con *Mezcla* > 0 se funden donde se tocan (la viscosidad se
mezcla en escala logarítmica; el color, lineal). Con *Mezcla* = 0 no se funden (aceite y agua).
El color llega al material como el atributo `miau_color`.

### Geometry Nodes
Panel "Control con Geometry Nodes". Un **campo** es cualquier objeto cuyos vértices (normalmente
generados por un modificador de nodos) empujan o guían al fluido. Hay cuatro ya hechos, que se
añaden con un botón y quedan en el archivo como grupos de nodos normales para modificarlos:
- **Seguir curva**: el líquido sigue el camino de una curva.
- **Hervir**: borbotones que cambian de sitio desde una superficie, con burbujas si la espuma
  está activada.
- **Remolino**: gira alrededor del eje Z del objeto, con succión opcional.
- **Empujar**: una malla empuja a lo largo de su normal (viento, chorro, atracción).

Para hacer los tuyos, guarda estos atributos por punto y termina en *Points to Vertices*:

| atributo | tipo | qué hace |
|---|---|---|
| `miau_fuerza` | vector | aceleración (m/s²) |
| `miau_velocidad` | vector | velocidad hacia la que lleva al líquido (m/s) |
| `miau_intensidad` | número | con qué rapidez impone esa velocidad (1/s) |
| `miau_radio` | número | alcance del punto (m) |
| `miau_burbujas` | número | burbujas por segundo (necesita Espuma) |

Los vectores van en ejes del objeto; mover, girar o animar el objeto mueve el campo.
El resultado también trae atributos para usar en tus nodos y materiales:
fluido `velocity`, `miau_color`, `miau_mezcla` (fracción de cada fluido), `id`;
espuma `velocity`, `miau_tipo` (0 rocío, 1 espuma, 2 burbuja), `miau_vida` (1 → 0).

## Flujo de trabajo con vista previa
1. Ajusta el material y pulsa **Vista previa**: simula a media resolución (unas 16 veces más
   rápido). Las capas pegadas a las paredes se calculan con la celda del horneado final.
2. En *Mallado → En la vista 3D* elige **Malla rápida** o **Puntos**. El render usa siempre la
   malla final. Con el método Líquida, activa *Bloquear interfaz* (menú Render) al renderizar
   animaciones, como con cualquier caché que cambia la malla en cada cuadro.
3. Cuando te guste, **Hornear final**.

## Rendimiento
Las colisiones exactas cuestan: con el mismo número de celdas, una escena de yogurt embarrado
en paredes tarda alrededor de 1.5 veces lo que tardaba en 0.4.0; un recipiente pequeño lleno
de rincones, hasta 3-4 veces. A cambio el contacto ya no depende de la resolución, así que se
puede bajar sin que el material se despegue de las caras.
El agua necesita muchos subpasos (el solver es explícito): es bastante más lenta que el yogurt.

## Límites conocidos
- El agua conserva el volumen con un error de pocos por ciento; en charcos de menos de ~5
  celdas de hondo se nota más (la primera capa junto al suelo queda algo apretada).
- En impactos muy violentos contra una lámina puede colarse alguna partícula suelta (del orden
  de 1 de cada 5 000 en la prueba de rotura de presa).
- Un hilo de slime se rompe cuando se estira más de 2-3 veces la separación entre partículas:
  para hilos largos hace falta más resolución.

## Pruebas del solver (sin Blender)
    cd core
    cargo test --release --lib                              # distancia y signo exactos en caras, aristas y vértices
    cargo run --release --example coltest -- cupthin 64 48  # vaso de paredes de 1/4 de celda (WATER=1 para agua)
    cargo run --release --example coltest -- edge 64 48     # borde de una mesa (otros: floor, tilt, edgebox, cup, sheet, paddle)
    cargo run --release --example dam -- 64 72              # rotura de presa (FOAM=1 para espuma)
    cargo run --release --example mix -- 48 60              # dos fluidos (CASE=pour | layers | side, DIFF=0 sin mezcla)
    cargo run --release --example slime -- 64 96            # CASE=drop | hang, KIND=slime | moco | flubber
    cargo run --release --example wall -- 96 96             # yogurt escurriendo por una pared
    cargo run --release --example nozzle -- 96 72           # barrido de viscosidad
