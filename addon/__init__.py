# MiauYogurt: solver MPM (Rust) para Blender 5.3
# Yogurt y cremas (Herschel-Bulkley), líquidos, agua con espuma, slime, y varios
# fluidos que se mezclan. Colisiones exactas con las mallas y control con Geometry Nodes.
# SPDX-License-Identifier: GPL-3.0-or-later

import json
import math
import os
import struct
import sys
import textwrap
import threading
import time
import zlib

import bpy
import numpy as np
from mathutils import Vector
from bpy.app.handlers import persistent
from bpy.props import (BoolProperty, EnumProperty, FloatProperty, FloatVectorProperty,
                       IntProperty, PointerProperty, StringProperty)

from . import updater

API_NEEDED = 10
FOLDER = os.path.dirname(os.path.abspath(__file__))
VERSION = updater.installed_version(FOLDER)

try:
    from . import miauyogurt_core as core
    CORE_ERROR = ""
    # tras actualizar con Blender abierto se queda cargado el solver viejo en memoria
    if getattr(core, "API", 0) < API_NEEDED:
        CORE_ERROR = ("Se actualizó el addon pero sigue cargado el solver anterior: "
                      "cierra y vuelve a abrir Blender")
        core = None
except Exception as e:  # el módulo nativo no cargó
    core = None
    CORE_ERROR = str(e)

# trabajo largo en marcha: None, "BAKE" (horneando) o "MESH" (mallando la caché). Va aquí y no en
# la escena: un deshacer o un cambio de escena a mitad del horneado no puede borrarlo
_BUSY = None

GN_NAME = "MiauYogurt Mallado v6"
GN_FOAM = "MiauYogurt Espuma v2"
A_DROP = "miau_gota"
MAT_NAME = "MiauYogurt"
MAT_WATER = "MiauYogurt Agua"
MAT_SLIME = "MiauYogurt Slime"
MAT_FOAM = "MiauYogurt Espuma"
RESULT_NAME = "MiauYogurt"
FOAM_NAME = "MiauYogurt Espuma"

# atributos que lee de los campos hechos con Geometry Nodes
A_FORCE = "miau_fuerza"
A_VEL = "miau_velocidad"
A_STRENGTH = "miau_intensidad"
A_RADIUS = "miau_radio"
A_BUBBLES = "miau_burbujas"
# atributos que deja en el resultado
A_COLOR = "miau_color"
A_MIX = "miau_mezcla"
A_KIND = "miau_tipo"
A_LIFE = "miau_vida"

# --------------------------------------------------------------------------
# Presets de material
# --------------------------------------------------------------------------

def _p(y, k, n, mu, ad, st, co, fr, ten=0.0, rho=1050.0, relax=0.3, flip=0.0, color=(0.86, 0.84, 0.79), look="CREMA"):
    return dict(yield_stress=y, consistency=k, flow_index=n, shear_modulus=mu, adhesion=ad, stickiness=st,
                cohesion=co, friction=fr, surface_tension=ten, density=rho, relax_time=relax, flip=flip,
                color=color, look=look)


PRESETS = {
    # yogurt y cremas: umbral (Pa), K (Pa·sⁿ), n, elasticidad (Pa), adherencia, pegajosidad, cohesión, fricción
    "BATIDO":  _p(35.0, 12.0, 0.45, 1000.0, 0.5, 0.85, 0.5, 0.6),
    "GRIEGO":  _p(127.0, 28.0, 0.35, 2500.0, 0.6, 0.9, 0.6, 0.6),
    "BEBIBLE": _p(7.0, 2.3, 0.55, 600.0, 0.35, 0.7, 0.35, 0.6),
    "CREMA":   _p(20.0, 7.0, 0.5, 800.0, 0.45, 0.8, 0.45, 0.6, color=(0.93, 0.88, 0.72)),
    # newtonianos: umbral 0 y n = 1; K es la viscosidad en Pa·s
    "AGUA":    _p(0.0, 0.001, 1.0, 1000.0, 0.0, 0.0, 0.0, 0.0, 0.07, 1000.0, 0.0, 0.5, (0.35, 0.62, 0.85), "AGUA"),
    "MAR":     _p(0.0, 0.001, 1.0, 1000.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1025.0, 0.0, 0.6, (0.05, 0.32, 0.42), "AGUA"),
    "ACEITE":  _p(0.0, 0.1, 1.0, 1000.0, 0.1, 0.3, 0.5, 0.1, 0.03, 900.0, 0.0, 0.2, (0.9, 0.75, 0.15), "AGUA"),
    "JARABE":  _p(0.0, 2.0, 1.0, 2000.0, 0.3, 0.5, 1.0, 0.3, 0.07, 1300.0, 0.0, 0.0, (0.55, 0.2, 0.05), "SLIME"),
    "MIEL":    _p(0.0, 20.0, 1.0, 5000.0, 0.5, 0.5, 1.0, 0.5, 0.07, 1400.0, 0.0, 0.0, (0.85, 0.5, 0.05), "SLIME"),
    "PASTA":   _p(0.0, 200.0, 1.0, 20000.0, 0.5, 0.5, 1.0, 0.6, 0.05, 1200.0, 0.0, 0.0, (0.8, 0.75, 0.6)),
    # elásticos: se estiran en hilos, recuperan parte de la forma y fluyen despacio
    # (K alto para que no escurran como líquido: lo que las hace fluir es la relajación)
    "SLIME":   _p(0.5, 300.0, 0.9, 600.0, 0.7, 0.9, 1.0, 0.5, 0.0, 1100.0, 1.2, 0.0, (0.25, 0.85, 0.3), "SLIME"),
    "MOCO":    _p(1.0, 40.0, 0.7, 150.0, 0.8, 0.9, 1.0, 0.4, 0.0, 1050.0, 0.5, 0.0, (0.62, 0.8, 0.3), "SLIME"),
    "FLUBBER": _p(2.0, 800.0, 1.0, 3000.0, 0.3, 0.6, 1.0, 0.6, 0.0, 1100.0, 5.0, 0.0, (0.2, 0.9, 0.6), "SLIME"),
    "LAVA":    _p(15.0, 120.0, 0.9, 6000.0, 0.4, 0.8, 1.0, 0.7, 0.0, 2600.0, 0.3, 0.0, (1.0, 0.25, 0.02), "SLIME"),
}

PRESET_ITEMS = [
    ("BATIDO", "Yogurt batido", "Escurre lento, deja capa y forma lóbulos"),
    ("GRIEGO", "Yogurt griego", "Muy espeso, casi no fluye, se apila con picos"),
    ("BEBIBLE", "Yogurt bebible", "Fluido pero cremoso"),
    ("CREMA", "Crema / natilla", "Intermedio"),
    ("AGUA", "Agua", "Salpica, forma olas y charcos delgados; conserva su volumen. Admite espuma"),
    ("MAR", "Agua de mar / oleaje", "Como el agua, algo más viva y sin tensión superficial: para olas con espuma"),
    ("ACEITE", "Aceite", "Newtoniano, 0.1 Pa·s; flota sobre el agua"),
    ("JARABE", "Jarabe", "Newtoniano, 2 Pa·s: chorro que se dobla un poco al caer"),
    ("MIEL", "Miel", "Newtoniano, 20 Pa·s: se amontona y se enrolla"),
    ("PASTA", "Pasta espesa", "Newtoniano, 200 Pa·s: cae como cuerda y se enrolla sobre sí misma"),
    ("SLIME", "Slime", "Elástico y pegajoso: aguanta un montón, cuelga un rato y se va aplanando despacio"),
    ("MOCO", "Moco", "Blando y húmedo: se estira en hilos finos que gotean y deja película"),
    ("FLUBBER", "Slime elástico", "Casi goma: tiembla y tarda mucho en perder la forma"),
    ("LAVA", "Lava", "Muy densa y viscosa: se hunde en el agua y avanza en lenguas"),
    ("CUSTOM", "Personalizado", ""),
]

# presets que piden conservación de volumen (líquidos que salpican)
WATERY = {"AGUA", "MAR", "ACEITE"}

MAT_KEYS = ("yield_stress", "consistency", "flow_index", "shear_modulus", "adhesion", "stickiness",
            "cohesion", "friction", "density", "relax_time", "flip", "color")

PARAM_VERSION = 1  # 1 = umbral y K calibrados en cizalla (0.4.0)


def apply_preset(self, context):
    """Vale para el material de la escena y para el propio de una fuente."""
    pr = PRESETS.get(self.preset)
    if pr:
        for k in MAT_KEYS:
            setattr(self, k, pr[k])
        if hasattr(self, "surface_tension"):  # ajustes que solo tiene la escena
            self.surface_tension = pr["surface_tension"]
            self.volume = self.preset in WATERY
            self.impact_damping = 0.15 if self.preset in WATERY else 0.8
    if hasattr(self, "param_version"):
        self.param_version = PARAM_VERSION


def mark_version(self, context):
    if hasattr(self, "param_version"):
        self.param_version = PARAM_VERSION


def migrate_scene(scene):
    """Escenas guardadas con 0.3.x: el umbral y K se medían con otros factores.
    Se convierten una vez para que el material se comporte igual que antes."""
    s = scene.miauyogurt
    if s.param_version >= PARAM_VERSION:
        return
    if s.is_property_set("yield_stress") or s.is_property_set("consistency"):
        n = s.flow_index
        y, k = s.yield_stress / math.sqrt(3.0), s.consistency * 2.0 ** (-(n + 1.0) / 2.0)
        s.yield_stress, s.consistency = y, k
    s.param_version = PARAM_VERSION


def view_update(self, context):
    apply_view(self.id_data)
    if self.mesh_method in SOLVER_MESHES:  # la malla cambia según el modo de vista
        refresh_result(self.id_data)


def surf_update(self, context):
    refresh_result(self.id_data)


def show_update(self, context):
    scene = self.id_data
    meta = read_meta(scene, self.show_cache)
    if meta and self.result:
        ensure_result(scene, meta.get("spacing"))
    refresh_result(scene)


def material_props():
    """Propiedades de un material: las comparten la escena y cada fuente con material propio."""
    return dict(
        preset=EnumProperty(name="Tipo", items=PRESET_ITEMS, default="BATIDO", update=apply_preset),
        yield_stress=FloatProperty(
            name="Umbral de fluencia (Pa)", default=35.0, min=0.0, soft_max=500.0, update=mark_version,
            description="Esfuerzo de cizalla debajo del cual el material se queda quieto (0 = líquido). "
                        "En una pared sostiene una capa de umbral / (densidad × 9.81) de grosor"),
        consistency=FloatProperty(
            name="Viscosidad K", default=12.0, min=0.0001, soft_max=1000.0, precision=3, update=mark_version,
            description="Consistencia en Pa·sⁿ. Con n = 1 y umbral 0 es la viscosidad en Pa·s "
                        "(agua 0.001, aceite 0.1, miel 10-20). Sube para que escurra más lento"),
        flow_index=FloatProperty(
            name="Índice de flujo n", default=0.45, min=0.1, max=1.5,
            description="Menor que 1: se adelgaza al moverse rápido. 1 = newtoniano (agua, miel)"),
        shear_modulus=FloatProperty(
            name="Elasticidad (Pa)", default=1000.0, min=10.0, soft_max=10000.0,
            description="Rigidez elástica antes de fluir. Bajo = gomoso, se estira más (slime)"),
        density=FloatProperty(
            name="Densidad (kg/m³)", default=1050.0, min=100.0, max=8000.0,
            description="Entre fluidos distintos, el más denso se hunde"),
        friction=FloatProperty(name="Fricción", default=0.6, min=0.0, max=2.0),
        stickiness=FloatProperty(
            name="Pegajosidad", default=0.85, min=0.0, max=1.0,
            description="Agarre a las superficies. 0 = resbala libre (agua), 1 = no desliza nada"),
        relax_time=FloatProperty(
            name="Relajación (s)", default=0.3, min=0.0, soft_max=5.0,
            description="Tiempo en que se libera la tensión elástica. Corto: fluye como líquido; largo: "
                        "se comporta como goma que fluye despacio (slime). 0 = nunca (umbral estricto)"),
        adhesion=FloatProperty(
            name="Adherencia", default=0.5, min=0.0, max=1.0,
            description="Qué tanto resiste despegarse de paredes y techos"),
        cohesion=FloatProperty(
            name="Cohesión", default=0.5, min=0.0, max=1.0,
            description="Tensión que aguanta antes de romperse en hilos/gotas (1 = hilos largos)"),
        flip=FloatProperty(
            name="Viveza", default=0.0, min=0.0, max=0.9,
            description="0 = movimiento amortiguado (cremas). Hacia 0.5-0.7 las salpicaduras y las olas duran "
                        "más (agua). Demasiado alto mete ruido"),
        color=FloatVectorProperty(
            name="Color", subtype="COLOR", size=3, min=0.0, max=1.0, default=(0.86, 0.84, 0.79),
            description="Color de este fluido. Llega al material como el atributo miau_color; "
                        "donde dos fluidos se mezclan, se mezcla"),
    )


class MIAUYOGURT_Settings(bpy.types.PropertyGroup):
    domain: PointerProperty(name="Dominio", type=bpy.types.Object,
                            description="Caja que limita la simulación")
    result: PointerProperty(name="Resultado", type=bpy.types.Object)
    foam_result: PointerProperty(name="Espuma", type=bpy.types.Object)
    cache_dir: StringProperty(name="Caché", subtype="DIR_PATH", default="//miauyogurt_cache/",
                              options={"ANIMATABLE", "PATH_SUPPORTS_BLEND_RELATIVE"})
    resolution: IntProperty(name="Resolución", default=128, min=16, max=640,
                            description="Celdas en el eje más largo del dominio")
    preview_scale: FloatProperty(name="Escala de vista previa", default=0.5, min=0.2, max=1.0,
                                 description="Fracción de la resolución usada en la vista previa. Con 0.5 simula "
                                             "unas 16 veces más rápido; las capas pegadas a las paredes se calculan "
                                             "con la celda del horneado final para que el resultado se parezca")
    show_cache: EnumProperty(name="Mostrar", items=[("FINAL", "Final", "Caché del horneado final"),
                                                    ("PREVIEW", "Vista previa", "Caché de la vista previa")],
                             default="PREVIEW", update=show_update)
    view_mode: EnumProperty(name="En la vista", items=[
        ("FINAL", "Malla final", "La misma malla que sale en el render (lento)"),
        ("FAST", "Malla rápida", "Malla con material y vóxeles más grandes, sin suavizados. El render sigue saliendo con la malla final"),
        ("POINTS", "Puntos", "Partículas con el material, sin mallar: lo más rápido. El render sigue saliendo con la malla final"),
    ], default="FAST", update=view_update)
    fast_factor: FloatProperty(name="Factor rápido", default=2.0, min=1.0, max=4.0, update=view_update,
                               description="Cuánto más grandes son los vóxeles de la malla rápida (2 = unas 8 veces menos trabajo)")
    mesh_method: EnumProperty(name="Método", items=[
        ("LIQUID", "Líquida", "Núcleos que se estiran según el fluido: superficie lisa, láminas y chorros finos sin "
                              "bultos de partícula. Se calcula en el solver y se guarda junto a la caché"),
        ("SPLASH", "splashsurf", "Alternativa: splashsurf (densidad SPH + marching cubes, con su limpieza, "
                                 "pesos de suavizado y suavizado laplaciano). Se guarda junto a la caché"),
        ("VOXEL", "Vóxeles", "El mallado de versiones anteriores, con nodos (esferas fundidas en vóxeles)"),
    ], default="LIQUID", update=surf_update)
    solver_backend: EnumProperty(name="Solver", items=[
        ("MPM", "MPM (MiauYogurt)", "El solver de siempre: yogurt, slime elástico, agua, espuma, mezcla y campos"),
        ("SALVA", "SPH (salva)", "Alternativa: SPH de salva3d (DFSPH) con viscosidad Herschel-Bulkley por partícula, "
                                 "colisiones exactas con las mallas, espuma, mezcla y campos. Sin elasticidad. Entre 7 y 25 veces más lento"),
    ], default="MPM")
    drop_cut: IntProperty(name="Gotas finas", default=6, min=0, max=60, update=surf_update,
                          description="Grupos sueltos de hasta este número de partículas no se mallan: salen como "
                                      "gotitas (puntos esféricos con el material del fluido). 0 = apagado")
    drop_split: IntProperty(name="Gotitas por partícula", default=4, min=1, max=16, update=surf_update,
                            description="Cada partícula de un grupo suelto se parte en este número de gotitas con el "
                                        "mismo volumen total: más = gotas más chicas (4 = 63 % del radio, 8 = la mitad)")
    surf_temporal: FloatProperty(name="Suavizado en el tiempo", default=0.5, min=0.0, max=0.9, update=surf_update,
                                 description="Mezcla la posición de cada partícula con la que traía del cuadro anterior "
                                             "(movida con su velocidad) antes de mallar: la superficie deja de 'hervir' "
                                             "entre cuadros. Solo corrige temblores menores a media separación")
    splash_smoothing: FloatProperty(name="Longitud de suavizado", default=2.0, min=1.0, max=4.0, update=surf_update,
                                    description="Alcance del núcleo, relativo al radio de partícula (splashsurf "
                                                "recomienda 1.2–2.2). Más = más liso, pero el volumen crece")
    splash_cube: FloatProperty(name="Tamaño de cubo", default=0.75, min=0.3, max=3.0, update=surf_update,
                               description="Arista de marching cubes relativa al radio de partícula "
                                           "(0.45 fino, 1.1 grueso)")
    splash_iso: FloatProperty(name="Umbral", default=0.5, min=0.05, max=1.5, update=surf_update,
                              description="Umbral de la superficie relativo a la densidad de reposo. Más alto = más "
                                          "delgada. 0.5 conserva el volumen con partículas MPM (splashsurf usa 0.6 "
                                          "para las suyas)")
    splash_iters: IntProperty(name="Suavizado", default=25, min=0, max=200, update=surf_update,
                              description="Pasadas de suavizado laplaciano de la malla")
    splash_weights: BoolProperty(name="Proteger gotas", default=True, update=surf_update,
                                 description="Pesos de suavizado según las vecinas: las gotas y chorros sueltos no se "
                                             "encogen con el suavizado")
    surf_radius: FloatProperty(name="Fusión", default=2.5, min=1.2, max=3.5, update=surf_update,
                               description="Alcance de cada partícula, en separaciones. Más = más liso y redondeado, "
                                           "menos = más detalle (y más grumos)")
    surf_detail: FloatProperty(name="Detalle", default=2.0, min=0.75, max=4.0, update=surf_update,
                               description="Vóxeles por separación de partícula. 2 suele bastar; 3 para primeros planos")
    surf_aniso: FloatProperty(name="Estirar núcleos", default=1.0, min=0.0, max=1.0, update=surf_update,
                              description="Cuánto se aplanan los núcleos en la superficie y en láminas. "
                                          "0 = esferas (como antes), 1 = lo más líquido")
    surf_stretch: FloatProperty(name="Estiramiento máximo", default=4.0, min=1.0, max=8.0, update=surf_update,
                                description="Hasta cuántas veces más ancho que grueso puede ser un núcleo. "
                                            "Más = láminas y chorros más finos y continuos")
    surf_smooth_pos: FloatProperty(name="Suavizar partículas", default=0.9, min=0.0, max=1.0, update=surf_update,
                                   description="Acerca cada partícula a la media de sus vecinas antes de mallar: "
                                               "quita el ruido de la superficie")
    surf_thickness: FloatProperty(name="Grosor", default=0.0, min=-0.5, max=0.5, update=surf_update,
                                  description="Mueve la superficie hacia fuera (+) o hacia dentro (−), en separaciones. "
                                              "0 = el volumen real del fluido")
    surf_iters: IntProperty(name="Pulido", default=8, min=0, max=40, update=surf_update,
                            description="Pasadas de suavizado de la malla (Taubin: alisa sin encoger)")
    mesh_on_bake: BoolProperty(name="Mallar al hornear", default=True,
                               description="Con los métodos Líquida y splashsurf, genera la malla de cada cuadro mientras hornea el final: "
                                           "luego la reproducción y el render no esperan")
    noise: FloatProperty(name="Ruido", default=0.05, min=0.0, max=1.0, update=mark_version,
                         description="Desorden en la velocidad de lo que emiten las fuentes (fracción de su "
                                     "velocidad). Rompe la simetría perfecta y los patrones de rejilla")
    vorticity: FloatProperty(name="Remolinos", default=0.25, min=0.0, max=1.0, update=mark_version,
                             description="Confinamiento de vorticidad: devuelve los remolinos pequeños que la rejilla "
                                         "amortigua. Se nota en líquidos que corren; en cremas espesas casi no hace nada")
    param_version: IntProperty(default=0)
    follow: BoolProperty(name="Seguir mientras hornea", default=True,
                         description="Mover la línea de tiempo y actualizar la vista en cada cuadro")
    threads: IntProperty(name="Hilos", default=0, min=0, max=128, description="0 = todos los núcleos")

    surface_tension: FloatProperty(name="Tensión superficial (N/m)", default=0.0, min=0.0, soft_max=1.0, precision=3,
                                   description="Redondea gotas, bordes de charcos y chorros (agua real: 0.07). "
                                               "En escenas grandes hacen falta valores mayores para que se note. 0 = apagada")
    adaptive_sound: BoolProperty(name="Subpasos adaptativos", default=True,
                                 description="Usa menos subpasos cuando el material está en capas delgadas o casi quieto")
    sound_speed: FloatProperty(name="Incompresibilidad", default=6.0, min=1.0, max=40.0,
                               description="Velocidad del sonido numérica máxima (m/s). Más alto = menos compresible pero más lento")
    cfl: FloatProperty(name="CFL", default=0.4, min=0.05, max=1.0)
    impact_damping: FloatProperty(name="Amortiguar impactos", default=0.8, min=0.0, max=2.0,
                                  description="Absorbe el rebote al chocar (más alto = se embarra más). "
                                              "Para agua, bajo (0.1-0.2): deja que salpique")
    contact_gap: FloatProperty(name="Separación de contacto", default=0.5, min=0.1, max=2.0,
                               description="A qué distancia de las caras se quedan las partículas, en huecos entre "
                                           "partículas. 0.5 = la malla del fluido toca la cara. Súbelo si asoma por "
                                           "detrás de un objeto delgado o transparente")

    # agua
    volume: BoolProperty(name="Conservar volumen", default=False,
                         description="Para líquidos que salpican (agua): evita que engorden al revolverse o se "
                                     "apelmacen contra las paredes, y hace que las gotas sueltas se junten al chocar. "
                                     "Para yogurt y cremas no hace falta")
    volume_time: FloatProperty(name="Tiempo de corrección (s)", default=0.05, min=0.005, max=1.0, precision=3,
                               description="En cuánto tiempo se corrige la presión hacia la densidad real. "
                                           "Más corto = volumen más exacto, movimiento algo más nervioso")
    # mezcla
    diffusion: FloatProperty(name="Mezcla (mm²/s)", default=20.0, min=0.0, soft_max=500.0,
                             description="Qué tan rápido se funden dos fluidos distintos al tocarse. 0 = no se mezclan "
                                         "(aceite y agua): siguen chocando y arrastrándose, pero cada uno conserva su "
                                         "material y su color")
    # espuma
    foam: BoolProperty(name="Espuma", default=False,
                       description="Genera rocío, espuma y burbujas donde el líquido rompe o atrapa aire. "
                                   "Sale como un segundo objeto de puntos")
    foam_rate: FloatProperty(name="Cantidad", default=30.0, min=0.0, soft_max=200.0,
                             description="Partículas de espuma por segundo que suelta cada partícula de agua cuando rompe con fuerza")
    foam_min_speed: FloatProperty(name="Velocidad mínima", default=0.6, min=0.0, soft_max=5.0, unit="VELOCITY",
                                  description="Por debajo de esta velocidad el agua no hace espuma")
    foam_max_speed: FloatProperty(name="Velocidad plena", default=2.5, min=0.1, soft_max=10.0, unit="VELOCITY",
                                  description="A partir de esta velocidad hace toda la espuma posible. "
                                              "En escenas pequeñas baja las dos velocidades")
    foam_trapped: FloatProperty(name="Aire atrapado", default=1.0, min=0.0, soft_max=4.0,
                                description="Espuma donde el agua choca consigo misma o se revuelve")
    foam_crest: FloatProperty(name="Crestas", default=1.0, min=0.0, soft_max=4.0,
                              description="Espuma en las crestas de las olas que avanzan")
    foam_lifetime: FloatProperty(name="Duración (s)", default=2.5, min=0.1, soft_max=20.0,
                                 description="Cuánto tarda en deshacerse la espuma de la superficie")
    foam_buoyancy: FloatProperty(name="Flotación de burbujas", default=2.0, min=0.0, soft_max=8.0,
                                 description="Con qué fuerza suben las burbujas (veces la gravedad)")
    foam_drag: FloatProperty(name="Arrastre de burbujas", default=0.7, min=0.0, max=1.0,
                             description="Cuánto las lleva el agua")
    foam_max: IntProperty(name="Máximo (miles)", default=1000, min=1, soft_max=10000,
                          description="Tope de partículas de espuma vivas, en miles")

    status: StringProperty(default="")


MIAUYOGURT_Settings.__annotations__.update(material_props())


class MIAUYOGURT_ObjectSettings(bpy.types.PropertyGroup):
    role: EnumProperty(name="Rol", items=[
        ("NONE", "Ninguno", ""),
        ("SOURCE", "Fuente", "Malla cerrada que genera fluido"),
        ("COLLIDER", "Colisionador", "Pared, suelo u objeto contra el que choca"),
        ("FIELD", "Campo de nodos", "Sus puntos empujan o guían al fluido. Normalmente los genera un modificador "
                                    "de Geometry Nodes (hervir, seguir un camino, remolino…)"),
    ], default="NONE")
    source_type: EnumProperty(name="Tipo", items=[
        ("FILL", "Relleno", "Llena el volumen una sola vez"),
        ("INFLOW", "Flujo", "Emite continuamente dentro del volumen"),
    ], default="FILL")
    velocity: FloatVectorProperty(name="Velocidad extra (mundo)", subtype="VELOCITY", size=3, default=(0, 0, 0))
    frame_start: IntProperty(name="Inicio", default=1)
    frame_end: IntProperty(name="Fin", default=1)
    animated: BoolProperty(name="Animado", default=False,
                           description="Sigue la animación del objeto cuadro a cuadro (rig, padre, keyframes)")
    thin: BoolProperty(name="Superficie delgada", default=False,
                       description="Lámina sin grosor (plano, cuchara de una sola cara): el fluido puede tocarla por "
                                   "los dos lados y no la atraviesa. Desactívalo en mallas cerradas con volumen "
                                   "(tienen dentro y fuera). Actívalo también si el fluido va DENTRO de una malla cerrada")
    col_margin: FloatProperty(name="Margen", default=0.0, soft_min=-0.01, soft_max=0.01, unit="LENGTH", precision=4,
                              description="Engorda (+) o adelgaza (-) la colisión de este objeto")
    narrow: BoolProperty(name="Abertura estrecha", default=False,
                         description="Para rendijas, bajo de puertas, bocas de botella: el material desliza por ahí "
                                     "en lugar de quedarse pegado tapando el paso")
    col_override: BoolProperty(name="Propiedades propias", default=False,
                               description="Usar fricción/pegajosidad/adherencia distintas a las del fluido en este objeto")
    col_friction: FloatProperty(name="Fricción", default=0.6, min=0.0, max=2.0)
    col_stickiness: FloatProperty(name="Pegajosidad", default=0.85, min=0.0, max=1.0)
    col_adhesion: FloatProperty(name="Adherencia", default=0.5, min=0.0, max=1.0)
    launch_axis: EnumProperty(name="Dirección", items=[
        ("NONE", "Sin disparo", ""),
        ("POS_X", "+X local", ""), ("NEG_X", "-X local", ""),
        ("POS_Y", "+Y local", ""), ("NEG_Y", "-Y local", ""),
        ("POS_Z", "+Z local", ""), ("NEG_Z", "-Z local", ""),
    ], default="NONE", description="Eje local del objeto hacia donde sale disparado el material")
    launch_speed: FloatProperty(name="Velocidad de salida", default=3.0, min=0.0, soft_max=15.0,
                                unit="VELOCITY", description="Qué tan fuerte sale disparado (m/s)")
    launch_spread: FloatProperty(name="Dispersión", default=6.0, min=0.0, max=90.0,
                                 description="Apertura del cono de salida en grados (salpica más)")
    inherit: FloatProperty(name="Heredar movimiento", default=1.0, min=0.0, max=2.0,
                           description="Cuánto de la velocidad del objeto se lleva el material (1 = todo)")
    visc_scale: FloatProperty(name="Viscosidad ×", default=1.0, min=0.0, soft_max=100.0, precision=3,
                              description="Multiplica la viscosidad K del material de la escena para lo que sale de aquí")
    yield_scale: FloatProperty(name="Umbral ×", default=1.0, min=0.0, soft_max=10.0, precision=3,
                               description="Multiplica el umbral de fluencia del material de la escena para lo que sale de aquí")
    own_material: BoolProperty(name="Material propio", default=False,
                               description="Esta fuente suelta otro fluido, con su propio material y color. En el mismo "
                                           "dominio chocan, flotan o se hunden según su densidad y, si la mezcla está "
                                           "activada, se funden entre sí. Caben 4 fluidos distintos")
    # campo de nodos
    field_radius: FloatProperty(name="Radio", default=0.05, min=0.001, soft_max=1.0, unit="LENGTH",
                                description=f"Alcance de cada punto, si no trae el atributo {A_RADIUS}")
    field_force: FloatVectorProperty(name="Fuerza (mundo)", subtype="ACCELERATION", size=3, default=(0, 0, 0),
                                     description=f"Aceleración que aplica cada punto, si no trae el atributo {A_FORCE} (m/s²)")
    field_strength: FloatProperty(name="Intensidad de la guía", default=8.0, min=0.0, soft_max=60.0,
                                  description=f"Con qué rapidez impone la velocidad de {A_VEL} (1/s), si el punto no trae "
                                              f"{A_STRENGTH}. 8 = en un octavo de segundo")
    field_scale: FloatProperty(name="Multiplicador", default=1.0, min=0.0, soft_max=10.0,
                               description="Multiplica las fuerzas y la intensidad de la guía de este campo")
    field_start: IntProperty(name="Desde", default=1, description="Primer cuadro en que actúa")
    field_end: IntProperty(name="Hasta", default=100000, description="Último cuadro en que actúa")


MIAUYOGURT_ObjectSettings.__annotations__.update(material_props())


def settings(scene):
    return scene.miauyogurt


# --------------------------------------------------------------------------
# Caché
# --------------------------------------------------------------------------

def cache_path(scene, kind):
    raw = settings(scene).cache_dir
    if not raw or (raw.startswith("//") and not bpy.data.filepath):
        # archivo sin guardar: "//" no apunta a ningún lado (acababa en la carpeta desde la que se abrió Blender)
        base = os.path.join(bpy.app.tempdir, "miauyogurt_cache")
    else:
        base = bpy.path.abspath(raw)
    return os.path.join(base, kind.lower())


def frame_file(scene, kind, frame):
    return os.path.join(cache_path(scene, kind), f"{frame:05d}.bin")


def read_meta(scene, kind):
    try:
        with open(os.path.join(cache_path(scene, kind), "meta.json")) as f:
            return json.load(f)
    except Exception:
        return None


MAGIC2 = b"MYG2"
MAGIC = b"MYG3"
F_COLOR, F_MIX, F_ID = 1, 2, 4


def load_frame(path):
    """Devuelve un diccionario con lo que haya en el cuadro (o None):
    pos, vel y, según el formato, color, mix, id, y la espuma (fpos, fvel, fkind, flife).
    Formato 3: "MYG3", partículas, espuma, banderas; posiciones float32, velocidades float16,
      [color u8×3] [mezcla u8×4] [id u32]; espuma: posiciones float32, velocidades float16, tipo u8, vida u8.
    Formato 2 (0.4.x): "MYG2", partículas, posiciones float32, velocidades float16.
    Formato 1 (0.3.x): posiciones y velocidades float32 intercaladas."""
    try:
        with open(path, "rb") as f:
            head = f.read(4)
            if head == MAGIC:
                n, m, flags = struct.unpack("<III", f.read(12))
                d = {"pos": np.fromfile(f, dtype="<f4", count=n * 3).reshape(-1, 3),
                     "vel": np.fromfile(f, dtype="<f2", count=n * 3).astype(np.float32).reshape(-1, 3)}
                if flags & F_COLOR:
                    d["color"] = np.fromfile(f, dtype=np.uint8, count=n * 3).reshape(-1, 3)
                if flags & F_MIX:
                    d["mix"] = np.fromfile(f, dtype=np.uint8, count=n * 4).reshape(-1, 4)
                if flags & F_ID:
                    d["id"] = np.fromfile(f, dtype="<u4", count=n)
                if m:
                    d["fpos"] = np.fromfile(f, dtype="<f4", count=m * 3).reshape(-1, 3)
                    d["fvel"] = np.fromfile(f, dtype="<f2", count=m * 3).astype(np.float32).reshape(-1, 3)
                    d["fkind"] = np.fromfile(f, dtype=np.uint8, count=m)
                    d["flife"] = np.fromfile(f, dtype=np.uint8, count=m)
                    if len(d["flife"]) != m:
                        return None
                if any(len(d[k]) != n for k in ("pos", "vel", "color", "mix", "id") if k in d):
                    return None
                return d
            if head == MAGIC2:
                n = struct.unpack("<I", f.read(4))[0]
                pos = np.fromfile(f, dtype="<f4", count=n * 3)
                vel = np.fromfile(f, dtype="<f2", count=n * 3)
                if pos.size != n * 3 or vel.size != n * 3:
                    return None
                return {"pos": pos.reshape(-1, 3), "vel": vel.astype(np.float32).reshape(-1, 3)}
        data = np.fromfile(path, dtype="<f4")
    except Exception:
        return None
    if data.size == 0 or data.size % 6:
        return None
    data = data.reshape(-1, 6)
    return {"pos": data[:, :3], "vel": data[:, 3:]}


def _attr(me, name, kind, domain="POINT"):
    a = me.attributes.get(name)
    if a is not None and (a.data_type != kind or a.domain != domain):
        me.attributes.remove(a)
        a = None
    return a or me.attributes.new(name, kind, domain)


def _rgba(u8):
    out = np.ones((len(u8), 4), dtype=np.float32)
    out[:, :u8.shape[1]] = u8.astype(np.float32) / 255.0
    return out


def set_points(me, d, default_color=None):
    """Vuelca un cuadro en una malla de solo vértices, con sus atributos."""
    pos = None if d is None else d.get("pos")
    # lo que dejó otro cuadro o el mallador y este no trae
    for name, key in ((A_DROP, None), (A_MIX, "mix"), ("id", "id")):
        if d is None or d.get(key) is None:
            a = me.attributes.get(name)
            if a is not None:
                me.attributes.remove(a)
    n = 0 if pos is None else len(pos)
    if len(me.vertices) != n or me.edges or me.polygons:
        me.clear_geometry()
        if n:
            me.vertices.add(n)
    if n:
        me.vertices.foreach_set("co", np.ascontiguousarray(pos, dtype=np.float32).ravel())
        _attr(me, "velocity", "FLOAT_VECTOR").data.foreach_set(
            "vector", np.ascontiguousarray(d["vel"], dtype=np.float32).ravel())
        col = d.get("color")
        if col is not None:
            rgba = _rgba(col)
        else:  # cachés antiguas: el color del material de la escena
            rgba = np.ones((n, 4), dtype=np.float32)
            if default_color is not None:
                rgba[:, :3] = default_color
        _attr(me, A_COLOR, "FLOAT_COLOR").data.foreach_set("color", rgba.ravel())
        if d.get("mix") is not None:
            _attr(me, A_MIX, "FLOAT_COLOR").data.foreach_set("color", _rgba(d["mix"]).ravel())
        if d.get("id") is not None:
            _attr(me, "id", "INT").data.foreach_set("value", d["id"].astype(np.int32))
    me.update()


def set_foam_points(me, d):
    pos = None if d is None else d.get("fpos")
    n = 0 if pos is None else len(pos)
    if len(me.vertices) != n or me.edges or me.polygons:
        me.clear_geometry()
        if n:
            me.vertices.add(n)
    if n:
        me.vertices.foreach_set("co", np.ascontiguousarray(pos, dtype=np.float32).ravel())
        _attr(me, "velocity", "FLOAT_VECTOR").data.foreach_set(
            "vector", np.ascontiguousarray(d["fvel"], dtype=np.float32).ravel())
        _attr(me, A_KIND, "INT").data.foreach_set("value", d["fkind"].astype(np.int32))
        _attr(me, A_LIFE, "FLOAT").data.foreach_set("value", d["flife"].astype(np.float32) / 255.0)
    me.update()


def _tmp(path):
    """Nombre provisional propio de cada hilo: dos no escriben a la vez en el mismo archivo."""
    return f"{path}.{threading.get_ident()}.tmp"


def save_frame(sim, path):
    """Guarda el cuadro recién simulado y devuelve lo mismo que `load_frame`."""
    n = sim.count()
    d = {"pos": np.frombuffer(sim.positions(), dtype="<f4").reshape(-1, 3),
         "vel": np.frombuffer(sim.velocities(), dtype="<f4").reshape(-1, 3),
         "color": np.frombuffer(sim.colors(), dtype=np.uint8).reshape(-1, 3),
         "id": np.frombuffer(sim.ids(), dtype="<u4")}
    flags = F_COLOR | F_ID
    if sim.fluids() > 1:
        d["mix"] = np.frombuffer(sim.mixes(), dtype=np.uint8).reshape(-1, 4)
        flags |= F_MIX
    m = sim.foam_count()
    if m:
        kl = np.frombuffer(sim.foam_kinds(), dtype=np.uint8).reshape(-1, 2)
        d["fpos"] = np.frombuffer(sim.foam_positions(), dtype="<f4").reshape(-1, 3)
        d["fvel"] = np.frombuffer(sim.foam_velocities(), dtype="<f4").reshape(-1, 3)
        d["fkind"], d["flife"] = np.ascontiguousarray(kl[:, 0]), np.ascontiguousarray(kl[:, 1])
    tmp = _tmp(path)
    with open(tmp, "wb") as f:  # escribir aparte y renombrar: nunca queda un cuadro a medias
        f.write(MAGIC + struct.pack("<III", n, m, flags))
        d["pos"].tofile(f)
        np.clip(d["vel"], -6.0e4, 6.0e4).astype("<f2").tofile(f)
        d["color"].tofile(f)
        if flags & F_MIX:
            d["mix"].tofile(f)
        d["id"].tofile(f)
        if m:
            d["fpos"].tofile(f)
            np.clip(d["fvel"], -6.0e4, 6.0e4).astype("<f2").tofile(f)
            d["fkind"].tofile(f)
            d["flife"].tofile(f)
    os.replace(tmp, path)
    return d


# --------------------------------------------------------------------------
# Malla líquida (núcleos anisotrópicos, calculada en el solver)
# --------------------------------------------------------------------------

MESH_MAGIC = b"MYM1"
MESH_VERSION = 3
_RENDERING = False


def rendering():
    if _RENDERING:
        return True
    try:
        return bpy.app.is_job_running("RENDER")
    except Exception:
        return False


SOLVER_MESHES = {"LIQUID", "SPLASH"}  # métodos que hace el módulo nativo (no los nodos)


def surf_params(s, fast=False):
    if s.mesh_method == "SPLASH":
        p = {"method": "SPLASH", "smoothing_length": float(s.splash_smoothing), "cube_size": float(s.splash_cube),
             "iso": float(s.splash_iso), "smooth_iters": int(s.splash_iters), "weights": bool(s.splash_weights)}
        if fast:
            p["cube_size"] *= float(s.fast_factor)
            p["smooth_iters"] = max(1, p["smooth_iters"] // 2)
        p.update(common_surf_params(s))
        return p
    p = {"radius": float(s.surf_radius), "voxel": 1.0 / float(s.surf_detail), "aniso": float(s.surf_aniso),
         "max_stretch": float(s.surf_stretch), "smooth_pos": float(s.surf_smooth_pos),
         "thickness": float(s.surf_thickness), "smooth_iters": int(s.surf_iters)}
    if fast:
        p["voxel"] *= float(s.fast_factor)
        p["smooth_iters"] = max(1, p["smooth_iters"] // 2)
    p.update(common_surf_params(s))
    return p


def common_surf_params(s):
    """Lo que comparten los dos malladores (gotas finas y suavizado en el tiempo)."""
    scene = s.id_data
    fps = scene.render.fps / scene.render.fps_base if isinstance(scene, bpy.types.Scene) else 24.0
    return {"spray_cut": int(s.drop_cut), "spray_split": int(s.drop_split),
            "temporal": float(s.surf_temporal), "frame_dt": 1.0 / max(fps, 1e-3)}


def temporal_blend(d, prev, spacing, dt, w):
    """Mezcla cada partícula con donde la ponía el cuadro anterior (posición + velocidad·dt).
    Solo corrige diferencias menores a media separación: el temblor de la superficie, no el
    movimiento (ni lo que rebotó en una pared)."""
    if prev is None or w <= 0.0 or "id" not in d or "id" not in prev or "vel" not in prev or not len(prev["id"]):
        return d
    ids, pid = d["id"], prev["id"]
    order = np.argsort(pid, kind="stable")
    sp = pid[order]
    k = np.clip(np.searchsorted(sp, ids), 0, len(sp) - 1)
    hit = sp[k] == ids
    if not hit.any():
        return d
    j = order[k[hit]]
    pos = np.array(d["pos"], dtype=np.float32, copy=True)
    pred = prev["pos"][j] + prev["vel"][j] * dt
    delta = pred - pos[hit]
    n = np.linalg.norm(delta, axis=1, keepdims=True)
    lim = 0.5 * spacing
    delta *= np.minimum(1.0, lim / np.maximum(n, 1e-12))
    pos[hit] += w * delta
    out = dict(d)
    out["pos"] = pos
    return out


def surf_file(scene, kind, frame, fast=False):
    return os.path.join(cache_path(scene, kind), "surf_fast" if fast else "surf", f"{frame:05d}.mym")


def surf_key(params, spacing):
    return zlib.crc32(json.dumps([params, round(float(spacing), 9), MESH_VERSION], sort_keys=True).encode())


def native(fn, *args, **kw):
    """Llama al módulo nativo. Un fallo interno suyo llega como PanicException, que se salta los
    `except Exception`: aquí se vuelve un error normal."""
    try:
        return fn(*args, **kw)
    except (Exception, KeyboardInterrupt, SystemExit):
        raise
    except BaseException as e:
        raise RuntimeError(f"fallo interno del solver: {e}") from None


def compute_surface(d, spacing, params, prev=None):
    """Partículas -> malla (no toca bpy: se puede llamar desde otro hilo)."""
    params = dict(params)
    w = params.pop("temporal", 0.0)
    dt = params.pop("frame_dt", 1.0 / 24.0)
    d = temporal_blend(d, prev, spacing, dt, w)
    pos = np.ascontiguousarray(d["pos"], dtype="<f4")
    vel = d.get("vel")
    col = d.get("color")
    fn = core.surface
    if params.pop("method", "LIQUID") == "SPLASH":
        if not getattr(core, "HAS_SPLASH", False):
            raise RuntimeError("este módulo se compiló sin splashsurf")
        fn = core.splash_surface
    vb, tb, velb, colb, dropb = native(
        fn, pos.tobytes(), None if vel is None else np.ascontiguousarray(vel, dtype="<f4").tobytes(),
        None if col is None else np.ascontiguousarray(col, dtype=np.uint8).tobytes(), float(spacing), **params)
    m = {"verts": np.frombuffer(vb, dtype="<f4").reshape(-1, 3),
         "tris": np.frombuffer(tb, dtype="<u4").reshape(-1, 3)}
    if velb:
        m["vel"] = np.frombuffer(velb, dtype="<f4").reshape(-1, 3)
    if colb:
        m["color"] = np.frombuffer(colb, dtype=np.uint8).reshape(-1, 3)
    if dropb:
        m["drops"] = np.frombuffer(dropb, dtype="<f4").reshape(-1, 10)
    return m


def save_surface(path, key, m):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    nv, nt = len(m["verts"]), len(m["tris"])
    nd = len(m["drops"]) if "drops" in m else 0
    flags = (1 if "vel" in m else 0) | (2 if "color" in m else 0) | (4 if nd else 0)
    tmp = _tmp(path)
    with open(tmp, "wb") as f:
        f.write(MESH_MAGIC + struct.pack("<IIII", key, nv, nt, flags))
        m["verts"].astype("<f4").tofile(f)
        m["tris"].astype("<u4").tofile(f)
        if flags & 1:
            np.clip(m["vel"], -6.0e4, 6.0e4).astype("<f2").tofile(f)
        if flags & 2:
            m["color"].astype(np.uint8).tofile(f)
        if flags & 4:
            f.write(struct.pack("<I", nd))
            m["drops"].astype("<f4").tofile(f)
    os.replace(tmp, path)


def load_surface(path, key):
    try:
        with open(path, "rb") as f:
            if f.read(4) != MESH_MAGIC:
                return None
            k, nv, nt, flags = struct.unpack("<IIII", f.read(16))
            if k != key:
                return None
            m = {"verts": np.fromfile(f, dtype="<f4", count=nv * 3).reshape(-1, 3),
                 "tris": np.fromfile(f, dtype="<u4", count=nt * 3).reshape(-1, 3)}
            if flags & 1:
                m["vel"] = np.fromfile(f, dtype="<f2", count=nv * 3).astype(np.float32).reshape(-1, 3)
            if flags & 2:
                m["color"] = np.fromfile(f, dtype=np.uint8, count=nv * 3).reshape(-1, 3)
            if flags & 4:
                (nd,) = struct.unpack("<I", f.read(4))
                m["drops"] = np.fromfile(f, dtype="<f4", count=nd * 10).reshape(-1, 10)
                if len(m["drops"]) != nd:
                    return None
            if any(len(m[k]) != nv for k in ("verts", "vel", "color") if k in m) or len(m["tris"]) != nt:
                return None
            if nt and int(m["tris"].max()) >= nv:  # índices rotos cerrarían Blender
                return None
            return m
    except (OSError, ValueError, struct.error):
        return None


def build_surface_file(path, key, d, spacing, params, prev=None):
    """Calcula y guarda la malla de un cuadro (sin bpy). `prev`: el cuadro anterior, para el
    suavizado en el tiempo."""
    m = compute_surface(d, spacing, params, prev)
    save_surface(path, key, m)
    return m


def get_surface(scene, kind, frame, d, fast=False):
    """Malla del cuadro: de la caché si está al día; si no, la calcula y la guarda."""
    meta = read_meta(scene, kind)
    if not meta or d is None:
        return None
    s = settings(scene)
    params = surf_params(s, fast)
    key = surf_key(params, meta["spacing"])
    path = surf_file(scene, kind, frame, fast)
    src = frame_file(scene, kind, frame)
    try:
        stale = os.path.getmtime(path) < os.path.getmtime(src)
    except OSError:
        stale = True
    m = None if stale else load_surface(path, key)
    if m is None:
        prev = prev_frame(scene, kind, frame) if params.get("temporal", 0.0) > 0.0 else None
        try:
            m = build_surface_file(path, key, d, meta["spacing"], params, prev)
        except OSError:  # caché de solo lectura: se calcula sin guardar
            m = compute_surface(d, meta["spacing"], params, prev)
    return m


def prev_frame(scene, kind, frame):
    p = frame_file(scene, kind, frame - 1)
    return load_frame(p) if os.path.exists(p) else None


def set_surface(me, m):
    """Vuelca una malla de triángulos con sus atributos. Las gotas finas van como vértices
    sueltos con su radio en `miau_gota` (el nodo las vuelve esferas)."""
    v, t = m["verts"], m["tris"]
    dr = m.get("drops")
    nd = 0 if dr is None else len(dr)
    if not len(t):
        v = v[:0]
    nv = len(v)
    me.clear_geometry()
    if nv + nd:
        me.vertices.add(nv + nd)
        co = np.ascontiguousarray(v, dtype=np.float32)
        if nd:
            co = np.concatenate([co.reshape(-1, 3), dr[:, 0:3]]).astype(np.float32)
        me.vertices.foreach_set("co", co.ravel())
        if nv:
            me.loops.add(t.size)
            me.loops.foreach_set("vertex_index", np.ascontiguousarray(t, dtype=np.int32).ravel())
            me.polygons.add(len(t))
            me.polygons.foreach_set("loop_start", np.arange(0, t.size, 3, dtype=np.int32))
        vel = m.get("vel")
        if vel is not None or nd:
            vv = np.zeros((nv + nd, 3), np.float32)
            if vel is not None and nv:
                vv[:nv] = vel[:nv]
            if nd:
                vv[nv:] = dr[:, 4:7]
            _attr(me, "velocity", "FLOAT_VECTOR").data.foreach_set("vector", vv.ravel())
        col = m.get("color")
        if col is not None or nd:
            cc = np.full((nv + nd, 3), 255, np.uint8)
            if col is not None and nv:
                cc[:nv] = col[:nv]
            if nd:
                cc[nv:] = np.clip(dr[:, 7:10], 0, 255).astype(np.uint8)
            _attr(me, A_COLOR, "FLOAT_COLOR").data.foreach_set("color", _rgba(cc).ravel())
        if nd:
            g = np.zeros(nv + nd, np.float32)
            g[nv:] = dr[:, 3]
            _attr(me, A_DROP, "FLOAT").data.foreach_set("value", g)
    me.update()


def wants_surface(s):
    return core is not None and s.mesh_method in SOLVER_MESHES and (rendering() or s.view_mode != "POINTS")


def wipe_cache(d, meta=False):
    """Borra los cuadros y las mallas guardadas de una carpeta de caché (nada más)."""
    for sub, exts in (("", (".bin", ".tmp")), ("surf", (".mym", ".tmp")), ("surf_fast", (".mym", ".tmp"))):
        sd = os.path.join(d, sub) if sub else d
        if not os.path.isdir(sd):
            continue
        for fn in os.listdir(sd):
            if fn.endswith(exts) or (meta and not sub and fn == "meta.json"):
                os.remove(os.path.join(sd, fn))


def start_cache(scene, sim, kind, res):
    d = cache_path(scene, kind)
    os.makedirs(d, exist_ok=True)
    wipe_cache(d)
    spacing = sim.spacing()
    s = settings(scene)
    with open(os.path.join(d, "meta.json"), "w") as f:
        json.dump({"spacing": spacing, "cell": sim.cell_size(), "resolution": res,
                   "fps": scene.render.fps / scene.render.fps_base, "foam": bool(s.foam),
                   "fluids": sim.fluids(), "version": 3}, f)
    return spacing


def show_frame(scene, d, frame=None):
    """Pone un cuadro (ya leído) en los objetos de resultado. Con `frame` y el método
    Líquida, el resultado es la malla ya hecha; si no, las partículas (las malla el nodo)."""
    s = settings(scene)
    obj = s.result
    if obj is not None and obj.type == "MESH":
        m = None
        if frame is not None and d is not None and wants_surface(s):
            try:
                m = get_surface(scene, s.show_cache, frame, d, fast=not rendering() and s.view_mode == "FAST")
            except Exception as e:
                print("MiauYogurt: no se pudo mallar el cuadro", frame, e)
        if m is not None:
            set_surface(obj.data, m)
        else:
            set_points(obj.data, d, tuple(s.color))
    fo = s.foam_result
    if fo is not None and fo.type == "MESH":
        set_foam_points(fo.data, d)


def refresh_result(scene, frame=None):
    s = settings(scene)
    if s.result is None and s.foam_result is None:
        return
    frame = scene.frame_current if frame is None else frame
    show_frame(scene, load_frame(frame_file(scene, s.show_cache, frame)), frame)


@persistent
def on_frame_change(scene, depsgraph=None):
    try:
        if _BUSY != "BAKE" and not _RENDERING:
            refresh_result(scene)
    except Exception as e:
        print("MiauYogurt:", e)


@persistent
def on_frame_pre(scene, depsgraph=None):
    """En el render el cuadro se carga antes de evaluar la escena."""
    try:
        if _RENDERING and _BUSY != "BAKE":
            refresh_result(scene)
    except Exception as e:
        print("MiauYogurt:", e)


@persistent
def on_render_init(scene, *_args):
    global _RENDERING
    _RENDERING = True
    try:
        refresh_result(scene)
    except Exception as e:
        print("MiauYogurt:", e)


@persistent
def on_render_done(scene, *_args):
    global _RENDERING
    _RENDERING = False
    try:
        refresh_result(scene)
    except Exception as e:
        print("MiauYogurt:", e)


@persistent
def on_load(*_args):
    """Al abrir un archivo: convertir parámetros viejos y volver a mostrar la caché."""
    global _RENDERING
    _RENDERING = False
    for scene in bpy.data.scenes:
        try:
            s = settings(scene)
            migrate_scene(scene)
            if s.result:
                refresh_result(scene)
        except Exception as e:
            print("MiauYogurt:", e)


# --------------------------------------------------------------------------
# Nodos: utilidades
# --------------------------------------------------------------------------

class _Tree:
    """Atajos para armar un grupo de nodos sin repetirse."""

    def __init__(self, name):
        self.ng = bpy.data.node_groups.new(name, "GeometryNodeTree")
        self.N, self.L = self.ng.nodes, self.ng.links

    def sock(self, name, kind, out=False, default=None, lo=None, hi=None, desc=None):
        s = self.ng.interface.new_socket(name, in_out="OUTPUT" if out else "INPUT", socket_type=kind)
        if default is not None:
            s.default_value = default
        if lo is not None:
            s.min_value = lo
        if hi is not None:
            s.max_value = hi
        if desc:
            s.description = desc
        return s

    def node(self, kind, x, y, **props):
        n = self.N.new(kind)
        n.location = (x, y)
        for k, v in props.items():
            setattr(n, k, v)
        return n

    def link(self, a, b):
        self.L.new(a, b)

    @staticmethod
    def i(node, name):
        """Entrada con ese nombre que esté en uso (hay nodos con una por tipo de dato)."""
        return next((s for s in node.inputs if s.name == name and s.enabled), None) or node.inputs[name]

    @staticmethod
    def o(node, name):
        return next((s for s in node.outputs if s.name == name and s.enabled), None) or node.outputs[name]

    def math(self, op, x, y, a=None, b=None):
        n = self.node("ShaderNodeMath", x, y, operation=op)
        for i, v in enumerate((a, b)):
            if v is None:
                continue
            if isinstance(v, (int, float)):
                n.inputs[i].default_value = v
            else:
                self.link(v, n.inputs[i])
        return n.outputs[0]

    def vmath(self, op, x, y, a=None, b=None, scale=None):
        n = self.node("ShaderNodeVectorMath", x, y, operation=op)
        for i, v in enumerate((a, b)):
            if v is None:
                continue
            if isinstance(v, (tuple, list)):
                n.inputs[i].default_value = v
            else:
                self.link(v, n.inputs[i])
        if scale is not None:
            if isinstance(scale, (int, float)):
                n.inputs["Scale"].default_value = scale
            else:
                self.link(scale, n.inputs["Scale"])
        return n.outputs["Value"] if op in {"LENGTH", "DOT_PRODUCT", "DISTANCE"} else n.outputs["Vector"]

    def store(self, geo, name, kind, value, x, y):
        """Guarda un atributo por punto y devuelve la geometría."""
        n = self.node("GeometryNodeStoreNamedAttribute", x, y, data_type=kind, domain="POINT")
        n.inputs["Name"].default_value = name
        self.link(geo, n.inputs["Geometry"])
        if isinstance(value, (int, float, tuple, list)):
            self.i(n, "Value").default_value = value
        else:
            self.link(value, self.i(n, "Value"))
        return n.outputs["Geometry"]


# --------------------------------------------------------------------------
# Resultado: objeto de puntos + modificador de Geometry Nodes que malla
# --------------------------------------------------------------------------

def build_mesher_group():
    """Partículas -> superficie. En la vista 3D puede ir en modo rápido (vóxeles más
    grandes, sin suavizados) o solo puntos; el render siempre usa la malla final.
    La malla hereda de las partículas la velocidad (motion blur) y el color."""
    ng = bpy.data.node_groups.get(GN_NAME)
    if ng:
        return ng
    t = _Tree(GN_NAME)
    ng = t.ng
    t.sock("Geometry", "NodeSocketGeometry")
    t.sock("Radio", "NodeSocketFloat", default=0.005, lo=0.0, desc="Radio de cada partícula al fundirse en superficie")
    t.sock("Tamaño de vóxel", "NodeSocketFloat", default=0.002, lo=0.0001,
           desc="Detalle de la malla. Más chico = más detalle y más lento")
    t.sock("Cierre", "NodeSocketFloat", default=0.004, lo=0.0, desc="Rellena huecos entre partículas sin engordar la forma")
    t.sock("Suavizado", "NodeSocketInt", default=2, lo=0, hi=20)
    t.sock("Relajar malla", "NodeSocketInt", default=2, lo=0, hi=30)
    t.sock("Fundir color", "NodeSocketInt", default=3, lo=0, hi=30,
           desc="Suaviza el color sobre la malla donde se mezclan fluidos")
    t.sock("Material", "NodeSocketMaterial")
    t.sock("Vista rápida", "NodeSocketBool", desc="Solo en la vista 3D: vóxeles más grandes y sin suavizados")
    t.sock("Factor rápido", "NodeSocketFloat", default=2.0, lo=1.0, hi=4.0)
    t.sock("Vista de puntos", "NodeSocketBool", desc="Solo en la vista 3D: partículas con material, sin mallar")
    t.sock("Geometry", "NodeSocketGeometry", out=True)
    node, L = t.node, t.link

    gi = node("NodeGroupInput", -1600, 0)
    go = node("NodeGroupOutput", 2200, 0)

    # ¿estamos en la vista 3D? (en el render siempre calidad final)
    isvp = node("GeometryNodeIsViewport", -1600, 500)
    fast = node("FunctionNodeBooleanMath", -1400, 500, operation="AND")
    pts = node("FunctionNodeBooleanMath", -1400, 350, operation="AND")
    L(isvp.outputs[0], fast.inputs[0])
    L(gi.outputs["Vista rápida"], fast.inputs[1])
    L(isvp.outputs[0], pts.inputs[0])
    L(gi.outputs["Vista de puntos"], pts.inputs[1])

    # vóxel: en rápido se multiplica; suavizados: en rápido se saltan
    vmul = t.math("MULTIPLY", -1400, -300, gi.outputs["Tamaño de vóxel"], gi.outputs["Factor rápido"])
    vox = node("GeometryNodeSwitch", -1200, -300, input_type="FLOAT")
    L(fast.outputs[0], vox.inputs["Switch"])
    L(gi.outputs["Tamaño de vóxel"], vox.inputs["False"])
    L(vmul, vox.inputs["True"])
    sm_it = node("GeometryNodeSwitch", -1200, -500, input_type="INT")
    L(fast.outputs[0], sm_it.inputs["Switch"])
    L(gi.outputs["Suavizado"], sm_it.inputs["False"])
    sm_it.inputs["True"].default_value = 0
    rl_it = node("GeometryNodeSwitch", -1200, -700, input_type="INT")
    L(fast.outputs[0], rl_it.inputs["Switch"])
    L(gi.outputs["Relajar malla"], rl_it.inputs["False"])
    rl_it.inputs["True"].default_value = 1
    # el radio no puede ser menor que el vóxel o las capas finas desaparecen
    rad = t.math("MAXIMUM", -1000, -150, gi.outputs["Radio"], vox.outputs["Output"])

    to_pts = node("GeometryNodeMeshToPoints", -1000, 0)
    sdf = node("GeometryNodePointsToSDFGrid", -800, 0)
    dil = node("GeometryNodeSDFGridOffset", -600, 0)
    mean = node("GeometryNodeSDFGridMean", -400, 0)
    neg = t.math("MULTIPLY", -600, -250, gi.outputs["Cierre"], -1.0)
    ero = node("GeometryNodeSDFGridOffset", -200, 0)
    g2m = node("GeometryNodeGridToMesh", 0, 0)
    g2m.inputs["Threshold"].default_value = 0.0

    pos_in = node("GeometryNodeInputPosition", 0, -250)
    blur = node("GeometryNodeBlurAttribute", 200, -250, data_type="FLOAT_VECTOR")
    setp = node("GeometryNodeSetPosition", 400, 0)

    L(gi.outputs["Geometry"], to_pts.inputs["Mesh"])
    L(to_pts.outputs["Points"], sdf.inputs["Points"])
    L(rad, sdf.inputs["Radius"])
    L(vox.outputs["Output"], sdf.inputs["Voxel Size"])
    L(sdf.outputs["SDF Grid"], dil.inputs["Grid"])
    # en 5.3 el offset positivo engorda: cierre = engordar, suavizar, encoger
    L(gi.outputs["Cierre"], dil.inputs["Distance"])
    L(dil.outputs["Grid"], mean.inputs["Grid"])
    L(sm_it.outputs["Output"], mean.inputs["Iterations"])
    L(mean.outputs["Grid"], ero.inputs["Grid"])
    L(neg, ero.inputs["Distance"])
    L(ero.outputs["Grid"], g2m.inputs["Grid"])
    L(g2m.outputs["Mesh"], setp.inputs["Geometry"])
    L(pos_in.outputs["Position"], t.i(blur, "Value"))
    L(rl_it.outputs["Output"], blur.inputs["Iterations"])
    L(t.o(blur, "Value"), setp.inputs["Position"])

    # cada vértice de la malla toma la velocidad y el color de la partícula más cercana
    near = node("GeometryNodeSampleNearest", 400, -300)
    L(gi.outputs["Geometry"], near.inputs["Geometry"])
    vel = node("GeometryNodeInputNamedAttribute", 400, -500, data_type="FLOAT_VECTOR")
    vel.inputs["Name"].default_value = "velocity"
    samp = node("GeometryNodeSampleIndex", 600, -300, data_type="FLOAT_VECTOR", domain="POINT")
    L(gi.outputs["Geometry"], samp.inputs["Geometry"])
    L(near.outputs["Index"], samp.inputs["Index"])
    L(t.o(vel, "Attribute"), t.i(samp, "Value"))
    geo = t.store(setp.outputs["Geometry"], "velocity", "FLOAT_VECTOR", t.o(samp, "Value"), 800, 0)

    col = node("GeometryNodeInputNamedAttribute", 800, -500, data_type="FLOAT_COLOR")
    col.inputs["Name"].default_value = A_COLOR
    csamp = node("GeometryNodeSampleIndex", 1000, -300, data_type="FLOAT_COLOR", domain="POINT")
    L(gi.outputs["Geometry"], csamp.inputs["Geometry"])
    L(near.outputs["Index"], csamp.inputs["Index"])
    L(t.o(col, "Attribute"), t.i(csamp, "Value"))
    cblur = node("GeometryNodeBlurAttribute", 1200, -300, data_type="FLOAT_COLOR")
    L(t.o(csamp, "Value"), t.i(cblur, "Value"))
    L(gi.outputs["Fundir color"], cblur.inputs["Iterations"])
    geo = t.store(geo, A_COLOR, "FLOAT_COLOR", t.o(cblur, "Value"), 1400, 0)

    smooth = node("GeometryNodeSetShadeSmooth", 1600, 0)
    L(geo, smooth.inputs["Mesh"])

    # rama de puntos: las partículas como esferitas con el mismo material
    prad = t.math("MULTIPLY", 1200, 350, gi.outputs["Radio"], 0.8)
    as_pts = node("GeometryNodeMeshToPoints", 1400, 350)
    L(gi.outputs["Geometry"], as_pts.inputs["Mesh"])
    L(prad, as_pts.inputs["Radius"])

    pick = node("GeometryNodeSwitch", 1800, 0, input_type="GEOMETRY")
    L(pts.outputs[0], pick.inputs["Switch"])
    L(smooth.outputs["Mesh"], pick.inputs["False"])
    L(as_pts.outputs["Points"], pick.inputs["True"])
    # si llega una malla ya hecha (métodos Líquida y splashsurf) se usa tal cual; sus gotas
    # finas (vértices sueltos con radio en miau_gota) se vuelven puntos esféricos
    dsz = node("GeometryNodeAttributeDomainSize", 1400, 650, component="MESH")
    L(gi.outputs["Geometry"], dsz.inputs["Geometry"])
    has_faces = node("FunctionNodeCompare", 1600, 650, data_type="INT", operation="GREATER_THAN")
    L(dsz.outputs["Face Count"], t.i(has_faces, "A"))
    t.i(has_faces, "B").default_value = 0
    gota = node("GeometryNodeInputNamedAttribute", 1200, 900, data_type="FLOAT")
    gota.inputs["Name"].default_value = A_DROP
    is_drop = node("FunctionNodeCompare", 1400, 900, data_type="FLOAT", operation="GREATER_THAN")
    L(t.o(gota, "Attribute"), t.i(is_drop, "A"))
    t.i(is_drop, "B").default_value = 0.0
    only_mesh = node("GeometryNodeDeleteGeometry", 1600, 450, domain="POINT")
    L(gi.outputs["Geometry"], only_mesh.inputs["Geometry"])
    L(is_drop.outputs["Result"], only_mesh.inputs["Selection"])
    ready = node("GeometryNodeSetShadeSmooth", 1800, 450)
    L(only_mesh.outputs["Geometry"], ready.inputs["Mesh"])
    drops = node("GeometryNodeMeshToPoints", 1600, 900)
    L(gi.outputs["Geometry"], drops.inputs["Mesh"])
    L(is_drop.outputs["Result"], drops.inputs["Selection"])
    L(t.o(gota, "Attribute"), drops.inputs["Radius"])
    join = node("GeometryNodeJoinGeometry", 2000, 450)
    L(ready.outputs["Mesh"], join.inputs["Geometry"])
    L(drops.outputs["Points"], join.inputs["Geometry"])
    pick2 = node("GeometryNodeSwitch", 2100, 200, input_type="GEOMETRY")
    # (solo el número de caras: "Exists" del atributo es un campo y el interruptor lo
    # leería siempre como falso)
    L(has_faces.outputs["Result"], pick2.inputs["Switch"])
    L(pick.outputs["Output"], pick2.inputs["False"])
    L(join.outputs["Geometry"], pick2.inputs["True"])
    setm = node("GeometryNodeSetMaterial", 2300, 0)
    L(pick2.outputs["Output"], setm.inputs["Geometry"])
    L(gi.outputs["Material"], setm.inputs["Material"])
    L(setm.outputs["Geometry"], go.inputs["Geometry"])
    go.location = (2500, 0)
    return ng


def build_foam_group():
    """Espuma: cada partícula es una esferita; se encogen según se deshacen."""
    ng = bpy.data.node_groups.get(GN_FOAM)
    if ng:
        return ng
    t = _Tree(GN_FOAM)
    ng = t.ng
    t.sock("Geometry", "NodeSocketGeometry")
    t.sock("Radio", "NodeSocketFloat", default=0.002, lo=0.0, desc="Radio de cada partícula de espuma")
    t.sock("Rocío", "NodeSocketBool", default=True, desc="Mostrar las gotas que vuelan")
    t.sock("Espuma", "NodeSocketBool", default=True, desc="Mostrar la espuma de la superficie")
    t.sock("Burbujas", "NodeSocketBool", default=True, desc="Mostrar las burbujas de dentro del agua")
    t.sock("Material", "NodeSocketMaterial")
    t.sock("Radio del rocío", "NodeSocketFloat", default=0.0008, lo=0.0,
           desc="Radio de las gotas que vuelan (de 0.5 a 1.5 veces este valor, al azar)")
    t.sock("Material del rocío", "NodeSocketMaterial")
    t.sock("Geometry", "NodeSocketGeometry", out=True)
    node, L = t.node, t.link
    gi = node("NodeGroupInput", -900, 0)
    go = node("NodeGroupOutput", 1100, 0)
    kind = node("GeometryNodeInputNamedAttribute", -900, -300, data_type="INT")
    kind.inputs["Name"].default_value = A_KIND
    life = node("GeometryNodeInputNamedAttribute", -900, -500, data_type="FLOAT")
    life.inputs["Name"].default_value = A_LIFE
    # ¿se muestra este tipo? (0 rocío, 1 espuma, 2 burbuja)
    show = None
    for i, name in enumerate(("Rocío", "Espuma", "Burbujas")):
        eq = node("FunctionNodeCompare", -650, -300 - 160 * i, data_type="INT", operation="EQUAL")
        L(t.o(kind, "Attribute"), t.i(eq, "A"))
        t.i(eq, "B").default_value = i
        both = node("FunctionNodeBooleanMath", -450, -300 - 160 * i, operation="AND")
        L(eq.outputs["Result"], both.inputs[0])
        L(gi.outputs[name], both.inputs[1])
        if show is None:
            show = both.outputs[0]
        else:
            o = node("FunctionNodeBooleanMath", -250, -300 - 160 * i, operation="OR")
            L(show, o.inputs[0])
            L(both.outputs[0], o.inputs[1])
            show = o.outputs[0]
    # radio: se encoge al deshacerse (nunca del todo)
    k = t.math("MULTIPLY_ADD", -250, 200, t.o(life, "Attribute"), 0.65)
    k.node.inputs[2].default_value = 0.35
    rad = t.math("MULTIPLY", -50, 200, gi.outputs["Radio"], k)
    # rocío aparte: gotas de agua chicas, de tamaño variado y con el material del fluido
    spray = node("FunctionNodeCompare", -650, -900, data_type="INT", operation="EQUAL")
    L(t.o(kind, "Attribute"), t.i(spray, "A"))
    t.i(spray, "B").default_value = 0
    not_spray = node("FunctionNodeBooleanMath", -50, -200, operation="NOT")
    L(spray.outputs["Result"], not_spray.inputs[0])
    sel_foam = node("FunctionNodeBooleanMath", 100, -200, operation="AND")
    L(show, sel_foam.inputs[0])
    L(not_spray.outputs["Boolean"], sel_foam.inputs[1])
    sel_spray = node("FunctionNodeBooleanMath", 100, -900, operation="AND")
    L(show, sel_spray.inputs[0])
    L(spray.outputs["Result"], sel_spray.inputs[1])
    rnd = node("FunctionNodeRandomValue", -250, -1100, data_type="FLOAT")
    rnd.inputs["Min"].default_value = 0.5
    rnd.inputs["Max"].default_value = 1.5
    srad = t.math("MULTIPLY", 100, -1100, gi.outputs["Radio del rocío"], rnd.outputs["Value"])
    to_pts = node("GeometryNodeMeshToPoints", 300, 0)
    L(gi.outputs["Geometry"], to_pts.inputs["Mesh"])
    L(sel_foam.outputs["Boolean"], to_pts.inputs["Selection"])
    L(rad, to_pts.inputs["Radius"])
    setm = node("GeometryNodeSetMaterial", 550, 0)
    L(to_pts.outputs["Points"], setm.inputs["Geometry"])
    L(gi.outputs["Material"], setm.inputs["Material"])
    sp_pts = node("GeometryNodeMeshToPoints", 300, -900)
    L(gi.outputs["Geometry"], sp_pts.inputs["Mesh"])
    L(sel_spray.outputs["Boolean"], sp_pts.inputs["Selection"])
    L(srad, sp_pts.inputs["Radius"])
    setm2 = node("GeometryNodeSetMaterial", 550, -900)
    L(sp_pts.outputs["Points"], setm2.inputs["Geometry"])
    L(gi.outputs["Material del rocío"], setm2.inputs["Material"])
    join = node("GeometryNodeJoinGeometry", 850, 0)
    L(setm.outputs["Geometry"], join.inputs["Geometry"])
    L(setm2.outputs["Geometry"], join.inputs["Geometry"])
    L(join.outputs["Geometry"], go.inputs["Geometry"])
    return ng


def _color_attr(mat, bsdf, socket="Base Color"):
    """Conecta el atributo de color del fluido al material."""
    nt = mat.node_tree
    at = nt.nodes.new("ShaderNodeAttribute")
    at.attribute_name = A_COLOR
    at.location = (bsdf.location.x - 300, bsdf.location.y)
    nt.links.new(at.outputs["Color"], bsdf.inputs[socket])
    return at


def build_material(look="CREMA"):
    """Material según el tipo de fluido. El color sale del atributo miau_color."""
    name = {"AGUA": MAT_WATER, "SLIME": MAT_SLIME}.get(look, MAT_NAME)
    mat = bpy.data.materials.get(name)
    if mat:
        return mat
    mat = bpy.data.materials.new(name)
    mat.use_nodes = True
    bsdf = next((n for n in mat.node_tree.nodes if n.type == "BSDF_PRINCIPLED"), None)
    if bsdf:
        if look == "AGUA":
            vals = {"Roughness": 0.02, "Transmission Weight": 1.0, "IOR": 1.333, "Base Color": (0.8, 0.93, 1.0, 1.0)}
        elif look == "SLIME":
            vals = {"Roughness": 0.12, "Transmission Weight": 0.35, "IOR": 1.4, "Subsurface Weight": 0.6,
                    "Subsurface Radius": (0.6, 1.0, 0.5), "Subsurface Scale": 0.01, "Coat Weight": 0.6,
                    "Coat Roughness": 0.05}
        else:
            vals = {"Roughness": 0.32, "Subsurface Weight": 0.85, "Subsurface Radius": (1.0, 0.75, 0.5),
                    "Subsurface Scale": 0.006, "Coat Weight": 0.15, "Coat Roughness": 0.25, "IOR": 1.35}
        for k, v in vals.items():
            if k in bsdf.inputs:
                try:
                    bsdf.inputs[k].default_value = v
                except Exception:
                    pass
        if look != "AGUA":  # el agua se queda transparente; su color es un tinte leve
            try:
                _color_attr(mat, bsdf)
            except Exception:
                pass
    return mat


def build_foam_material():
    mat = bpy.data.materials.get(MAT_FOAM)
    if mat:
        return mat
    mat = bpy.data.materials.new(MAT_FOAM)
    mat.use_nodes = True
    bsdf = next((n for n in mat.node_tree.nodes if n.type == "BSDF_PRINCIPLED"), None)
    if bsdf:
        for k, v in {"Base Color": (0.95, 0.97, 1.0, 1.0), "Roughness": 0.6, "Subsurface Weight": 0.3,
                     "Subsurface Scale": 0.01}.items():
            if k in bsdf.inputs:
                try:
                    bsdf.inputs[k].default_value = v
                except Exception:
                    pass
    return mat


def get_mod_input(mod, name):
    ng = mod.node_group
    for item in ng.interface.items_tree:
        if getattr(item, "in_out", None) == "INPUT" and item.name == name:
            props = getattr(mod, "properties", None)
            if props is not None and hasattr(props, "inputs"):
                return getattr(props.inputs, item.identifier).value
            return mod[item.identifier]
    return None


def set_mod_input(mod, name, value):
    ng = mod.node_group
    for item in ng.interface.items_tree:
        if getattr(item, "in_out", None) == "INPUT" and item.name == name:
            props = getattr(mod, "properties", None)
            if props is not None and hasattr(props, "inputs"):  # Blender 5.x
                getattr(props.inputs, item.identifier).value = value
            else:  # Blender 4.x
                mod[item.identifier] = value
            return True
    return False


def group_modifier(obj, prefix):
    if obj is None:
        return None
    return next((m for m in obj.modifiers if m.type == "NODES" and m.node_group
                 and m.node_group.name.startswith(prefix)), None)


def result_modifier(obj):
    return group_modifier(obj, GN_NAME)


def apply_view(scene):
    """Pasa el modo de vista (final / rápida / puntos) al modificador del resultado."""
    s = settings(scene)
    mod = result_modifier(s.result)
    if mod is None:
        return
    set_mod_input(mod, "Vista rápida", s.view_mode == "FAST")
    set_mod_input(mod, "Vista de puntos", s.view_mode == "POINTS")
    set_mod_input(mod, "Factor rápido", s.fast_factor)
    s.result.update_tag()


def scene_look(s):
    return PRESETS.get(s.preset, {}).get("look", "AGUA" if s.yield_stress == 0.0 and s.consistency < 0.5 else "CREMA")


def usable_result(scene, obj):
    """El objeto de resultado, de vuelta en la escena si el usuario lo borró (el ajuste lo mantiene
    vivo en el archivo aunque ya no esté en ninguna escena). None si hay que crear otro."""
    if obj is None or obj.type != "MESH":
        return None
    if scene.objects.get(obj.name) != obj:
        if obj.users_scene:  # es el de otra escena
            return None
        scene.collection.objects.link(obj)
    return obj


def ensure_result(scene, spacing=None):
    s = settings(scene)
    obj = usable_result(scene, s.result)
    if obj is None:
        me = bpy.data.meshes.new(RESULT_NAME)
        obj = bpy.data.objects.new(RESULT_NAME, me)
        scene.collection.objects.link(obj)
        s.result = obj
    ng = build_mesher_group()
    mod = result_modifier(obj)
    if mod is None:
        # el mallador de versiones anteriores se sustituye conservando sus valores
        old = next((m for m in obj.modifiers if m.type == "NODES" and m.node_group
                    and m.node_group.name.startswith("MiauYogurt Mallado")), None)
        keep = {}
        if old is not None:
            for name in ("Radio", "Tamaño de vóxel", "Cierre", "Suavizado", "Relajar malla", "Material"):
                try:
                    keep[name] = get_mod_input(old, name)
                except Exception:
                    pass
            obj.modifiers.remove(old)
        mod = obj.modifiers.new("MiauYogurt Mallado", "NODES")
        mod.node_group = ng
        mat = keep.pop("Material", None) or build_material(scene_look(s))
        if mat.name not in obj.data.materials:
            obj.data.materials.append(mat)
        set_mod_input(mod, "Material", mat)
        for name, val in keep.items():
            if val is not None:
                set_mod_input(mod, name, val)
    if spacing:
        for name, val in (("Radio", 1.2 * spacing), ("Tamaño de vóxel", 0.5 * spacing), ("Cierre", 0.5 * spacing)):
            set_mod_input(mod, name, val)
    apply_view(scene)
    return obj


def ensure_foam_result(scene, spacing=None):
    s = settings(scene)
    obj = usable_result(scene, s.foam_result)
    if obj is None:
        me = bpy.data.meshes.new(FOAM_NAME)
        obj = bpy.data.objects.new(FOAM_NAME, me)
        scene.collection.objects.link(obj)
        s.foam_result = obj
    mod = group_modifier(obj, GN_FOAM)
    if mod is None:
        # la espuma de versiones anteriores se sustituye conservando radio y material
        old = next((m for m in obj.modifiers if m.type == "NODES" and m.node_group
                    and m.node_group.name.startswith("MiauYogurt Espuma")), None)
        keep = {}
        if old is not None:
            for name in ("Radio", "Material", "Rocío", "Espuma", "Burbujas"):
                try:
                    keep[name] = get_mod_input(old, name)
                except Exception:
                    pass
            obj.modifiers.remove(old)
        mod = obj.modifiers.new("MiauYogurt Espuma", "NODES")
        mod.node_group = build_foam_group()
        mat = keep.pop("Material", None) or build_foam_material()
        if mat.name not in obj.data.materials:
            obj.data.materials.append(mat)
        set_mod_input(mod, "Material", mat)
        water = build_material("AGUA")
        if water.name not in obj.data.materials:
            obj.data.materials.append(water)
        set_mod_input(mod, "Material del rocío", water)
        for name, val in keep.items():
            if val is not None:
                set_mod_input(mod, name, val)
    if spacing:
        set_mod_input(mod, "Radio", 0.45 * spacing)
    return obj


# --------------------------------------------------------------------------
# Campos de control con Geometry Nodes
# --------------------------------------------------------------------------

FIELD_GROUPS = {
    "PATH": "MiauYogurt Campo: Seguir curva",
    "BOIL": "MiauYogurt Campo: Hervir",
    "VORTEX": "MiauYogurt Campo: Remolino",
    "PUSH": "MiauYogurt Campo: Empujar",
}


def _field_out(t, geo, x):
    """Los campos terminan como vértices sueltos, que es lo que lee el horneado."""
    conv = t.node("GeometryNodePointsToVertices", x, 0)
    t.link(geo, conv.inputs["Points"])
    go = t.node("NodeGroupOutput", x + 200, 0)
    t.link(conv.outputs["Mesh"], go.inputs["Geometry"])


def build_field_path():
    """El líquido sigue una curva: puntos a lo largo de ella con la velocidad de su tangente."""
    name = FIELD_GROUPS["PATH"]
    if bpy.data.node_groups.get(name):
        return bpy.data.node_groups[name]
    t = _Tree(name)
    t.sock("Geometry", "NodeSocketGeometry")
    t.sock("Curva", "NodeSocketObject", desc="La curva que marca el camino")
    t.sock("Separación", "NodeSocketFloat", default=0.02, lo=0.001, desc="Distancia entre puntos de control")
    t.sock("Velocidad", "NodeSocketFloat", default=1.0, desc="Velocidad a la que lleva el líquido (m/s). Negativa = al revés")
    t.sock("Radio", "NodeSocketFloat", default=0.04, lo=0.001, desc="Grosor del 'tubo' dentro del que guía")
    t.sock("Intensidad", "NodeSocketFloat", default=10.0, lo=0.0, desc="Con qué rapidez impone esa velocidad (1/s)")
    t.sock("Hacia el eje", "NodeSocketFloat", default=0.0, desc="Empuje extra hacia arriba para vencer la gravedad (m/s²)")
    t.sock("Geometry", "NodeSocketGeometry", out=True)
    gi = t.node("NodeGroupInput", -900, 0)
    info = t.node("GeometryNodeObjectInfo", -700, 0, transform_space="RELATIVE")
    t.link(gi.outputs["Curva"], info.inputs["Object"])
    res = t.node("GeometryNodeResampleCurve", -500, 0)
    try:
        res.mode = "LENGTH"
    except Exception:
        try:
            res.inputs["Mode"].default_value = "Length"
        except Exception:
            pass
    t.link(info.outputs["Geometry"], res.inputs["Curve"])
    t.link(gi.outputs["Separación"], res.inputs["Length"])
    c2p = t.node("GeometryNodeCurveToPoints", -300, 0)
    try:
        c2p.mode = "EVALUATED"
    except Exception:
        try:
            c2p.inputs["Mode"].default_value = "Evaluated"
        except Exception:
            pass
    t.link(res.outputs["Curve"], c2p.inputs["Curve"])
    vel = t.vmath("SCALE", -100, -250, c2p.outputs["Tangent"], scale=gi.outputs["Velocidad"])
    geo = t.store(c2p.outputs["Points"], A_VEL, "FLOAT_VECTOR", vel, 100, 0)
    geo = t.store(geo, A_RADIUS, "FLOAT", gi.outputs["Radio"], 300, 0)
    geo = t.store(geo, A_STRENGTH, "FLOAT", gi.outputs["Intensidad"], 500, 0)
    up = t.node("ShaderNodeCombineXYZ", 500, -250)
    t.link(gi.outputs["Hacia el eje"], up.inputs["Z"])
    geo = t.store(geo, A_FORCE, "FLOAT_VECTOR", up.outputs["Vector"], 700, 0)
    _field_out(t, geo, 900)
    return t.ng


def build_field_boil():
    """Hervir: borbotones que cambian de sitio en cada cuadro sobre una superficie
    (el fondo de la olla), con burbujas si la espuma está activada."""
    name = FIELD_GROUPS["BOIL"]
    if bpy.data.node_groups.get(name):
        return bpy.data.node_groups[name]
    t = _Tree(name)
    t.sock("Geometry", "NodeSocketGeometry")
    t.sock("Superficie", "NodeSocketObject", desc="Malla desde la que suben los borbotones (el fondo). Vacío = este objeto")
    t.sock("Densidad", "NodeSocketFloat", default=400.0, lo=0.0, desc="Borbotones por metro cuadrado en cada cuadro")
    t.sock("Fuerza", "NodeSocketFloat", default=40.0, desc="Empuje hacia arriba de cada borbotón (m/s²)")
    t.sock("Radio", "NodeSocketFloat", default=0.012, lo=0.001, desc="Tamaño de cada borbotón")
    t.sock("Burbujas", "NodeSocketFloat", default=60.0, lo=0.0, desc="Burbujas por segundo en cada borbotón (necesita Espuma)")
    t.sock("Cada cuántos cuadros", "NodeSocketInt", default=2, lo=1, desc="Cada cuánto cambian de sitio")
    t.sock("Semilla", "NodeSocketInt", default=0)
    t.sock("Geometry", "NodeSocketGeometry", out=True)
    gi = t.node("NodeGroupInput", -1100, 0)
    info = t.node("GeometryNodeObjectInfo", -900, 150, transform_space="RELATIVE")
    t.link(gi.outputs["Superficie"], info.inputs["Object"])
    # sin objeto, la malla de este mismo objeto
    has = t.node("GeometryNodeAttributeDomainSize", -700, 300, component="MESH")
    t.link(info.outputs["Geometry"], has.inputs["Geometry"])
    any_face = t.node("FunctionNodeCompare", -500, 300, data_type="INT", operation="GREATER_THAN")
    t.link(has.outputs["Face Count"], t.i(any_face, "A"))
    src = t.node("GeometryNodeSwitch", -300, 150, input_type="GEOMETRY")
    t.link(any_face.outputs["Result"], src.inputs["Switch"])
    t.link(gi.outputs["Geometry"], src.inputs["False"])
    t.link(info.outputs["Geometry"], src.inputs["True"])
    # semilla que cambia con el tiempo
    tm = t.node("GeometryNodeInputSceneTime", -900, -250)
    step = t.math("DIVIDE", -700, -250, tm.outputs["Frame"], gi.outputs["Cada cuántos cuadros"])
    fl = t.math("FLOOR", -500, -250, step)
    seed = t.math("ADD", -300, -250, fl, gi.outputs["Semilla"])
    dist = t.node("GeometryNodeDistributePointsOnFaces", -100, 150)
    t.link(src.outputs["Output"], dist.inputs["Mesh"])
    t.link(gi.outputs["Densidad"], dist.inputs["Density"])
    t.link(seed, dist.inputs["Seed"])
    # cada borbotón con una fuerza distinta
    rnd = t.node("FunctionNodeRandomValue", -100, -250, data_type="FLOAT")
    t.i(rnd, "Min").default_value = 0.3
    t.i(rnd, "Max").default_value = 1.0
    t.link(seed, rnd.inputs["Seed"])
    f = t.math("MULTIPLY", 100, -250, t.o(rnd, "Value"), gi.outputs["Fuerza"])
    up = t.node("ShaderNodeCombineXYZ", 300, -250)
    t.link(f, up.inputs["Z"])
    geo = t.store(dist.outputs["Points"], A_FORCE, "FLOAT_VECTOR", up.outputs["Vector"], 500, 150)
    geo = t.store(geo, A_RADIUS, "FLOAT", gi.outputs["Radio"], 700, 150)
    geo = t.store(geo, A_BUBBLES, "FLOAT", gi.outputs["Burbujas"], 900, 150)
    _field_out(t, geo, 1100)
    return t.ng


def build_field_vortex():
    """Remolino alrededor del eje Z del objeto: el líquido gira y, si se quiere, se va al centro."""
    name = FIELD_GROUPS["VORTEX"]
    if bpy.data.node_groups.get(name):
        return bpy.data.node_groups[name]
    t = _Tree(name)
    t.sock("Geometry", "NodeSocketGeometry")
    t.sock("Radio del remolino", "NodeSocketFloat", default=0.15, lo=0.01)
    t.sock("Altura", "NodeSocketFloat", default=0.1, lo=0.0, desc="Hasta dónde llega a lo largo del eje")
    t.sock("Vueltas por segundo", "NodeSocketFloat", default=1.0, desc="Negativo = gira al revés")
    t.sock("Succión", "NodeSocketFloat", default=0.0, desc="Velocidad hacia el eje (m/s); negativa = hacia fuera")
    t.sock("Intensidad", "NodeSocketFloat", default=6.0, lo=0.0, desc="Con qué rapidez impone el giro (1/s)")
    t.sock("Puntos", "NodeSocketInt", default=400, lo=8, hi=20000)
    t.sock("Geometry", "NodeSocketGeometry", out=True)
    gi = t.node("NodeGroupInput", -1300, 0)
    pts = t.node("GeometryNodePoints", -1100, 0)
    t.link(gi.outputs["Puntos"], pts.inputs["Count"])
    # puntos al azar dentro de un cilindro
    idx = t.node("GeometryNodeInputIndex", -1300, -300)
    rnd = t.node("FunctionNodeRandomValue", -1100, -300, data_type="FLOAT_VECTOR")
    t.link(idx.outputs["Index"], rnd.inputs["ID"])
    sep = t.node("ShaderNodeSeparateXYZ", -900, -300)
    t.link(t.o(rnd, "Value"), sep.inputs["Vector"])
    r = t.math("MULTIPLY", -700, -200, t.math("SQRT", -850, -200, sep.outputs["X"]), gi.outputs["Radio del remolino"])
    ang = t.math("MULTIPLY", -700, -350, sep.outputs["Y"], math.tau)
    cx = t.math("MULTIPLY", -500, -200, r, t.math("COSINE", -650, -260, ang))
    cy = t.math("MULTIPLY", -500, -350, r, t.math("SINE", -650, -410, ang))
    cz = t.math("MULTIPLY", -500, -500, t.math("SUBTRACT", -650, -500, sep.outputs["Z"], 0.5), gi.outputs["Altura"])
    pos = t.node("ShaderNodeCombineXYZ", -300, -300)
    t.link(cx, pos.inputs["X"])
    t.link(cy, pos.inputs["Y"])
    t.link(cz, pos.inputs["Z"])
    setp = t.node("GeometryNodeSetPosition", -100, 0)
    t.link(pts.outputs["Points"], setp.inputs["Geometry"])
    t.link(pos.outputs["Vector"], setp.inputs["Position"])
    # velocidad: giro (eje × posición) × 2π·vueltas, menos succión hacia el eje
    radial = t.node("ShaderNodeCombineXYZ", -100, -300)
    t.link(cx, radial.inputs["X"])
    t.link(cy, radial.inputs["Y"])
    swirl = t.vmath("CROSS_PRODUCT", 100, -300, (0.0, 0.0, 1.0), radial.outputs["Vector"])
    omega = t.math("MULTIPLY", 100, -480, gi.outputs["Vueltas por segundo"], math.tau)
    v_spin = t.vmath("SCALE", 300, -300, swirl, scale=omega)
    inward = t.vmath("SCALE", 300, -480, t.vmath("NORMALIZE", 100, -620, radial.outputs["Vector"]),
                     scale=t.math("MULTIPLY", 100, -760, gi.outputs["Succión"], -1.0))
    vel = t.vmath("ADD", 500, -300, v_spin, inward)
    geo = t.store(setp.outputs["Geometry"], A_VEL, "FLOAT_VECTOR", vel, 700, 0)
    # cada punto cubre su trozo del cilindro
    rad = t.math("MULTIPLY", 700, -300, gi.outputs["Radio del remolino"], 0.35)
    geo = t.store(geo, A_RADIUS, "FLOAT", rad, 900, 0)
    geo = t.store(geo, A_STRENGTH, "FLOAT", gi.outputs["Intensidad"], 1100, 0)
    _field_out(t, geo, 1300)
    return t.ng


def build_field_push():
    """Empujar: puntos repartidos por la malla del objeto, con una fuerza fija o a lo largo de la normal."""
    name = FIELD_GROUPS["PUSH"]
    if bpy.data.node_groups.get(name):
        return bpy.data.node_groups[name]
    t = _Tree(name)
    t.sock("Geometry", "NodeSocketGeometry")
    t.sock("Densidad", "NodeSocketFloat", default=600.0, lo=0.0, desc="Puntos por metro cuadrado de la malla")
    t.sock("Fuerza", "NodeSocketVector", default=(0.0, 0.0, 0.0), desc="Aceleración fija (m/s²), en ejes del objeto")
    t.sock("A lo largo de la normal", "NodeSocketFloat", default=5.0, desc="Empuje según la normal de la cara (m/s²)")
    t.sock("Radio", "NodeSocketFloat", default=0.03, lo=0.001)
    t.sock("Geometry", "NodeSocketGeometry", out=True)
    gi = t.node("NodeGroupInput", -700, 0)
    dist = t.node("GeometryNodeDistributePointsOnFaces", -500, 0)
    t.link(gi.outputs["Geometry"], dist.inputs["Mesh"])
    t.link(gi.outputs["Densidad"], dist.inputs["Density"])
    along = t.vmath("SCALE", -300, -250, dist.outputs["Normal"], scale=gi.outputs["A lo largo de la normal"])
    force = t.vmath("ADD", -100, -250, along, gi.outputs["Fuerza"])
    geo = t.store(dist.outputs["Points"], A_FORCE, "FLOAT_VECTOR", force, 100, 0)
    geo = t.store(geo, A_RADIUS, "FLOAT", gi.outputs["Radio"], 300, 0)
    _field_out(t, geo, 500)
    return t.ng


FIELD_BUILDERS = {"PATH": build_field_path, "BOIL": build_field_boil, "VORTEX": build_field_vortex, "PUSH": build_field_push}


def _named(me, name, kind, n):
    """Atributo por punto como arreglo numpy, o None si no está."""
    a = me.attributes.get(name)
    if a is None or a.domain != "POINT" or len(a.data) != n:
        return None
    try:
        if kind == "V" and a.data_type == "FLOAT_VECTOR":
            out = np.empty(n * 3, dtype=np.float32)
            a.data.foreach_get("vector", out)
            return out.reshape(-1, 3)
        if kind == "F" and a.data_type in {"FLOAT", "INT"}:
            out = np.empty(n, dtype=np.float32)
            a.data.foreach_get("value", out)
            return out
    except Exception:
        return None
    return None


def field_points(obj, depsgraph):
    """Puntos de control de un objeto 'campo' en el cuadro actual, ya en espacio mundo:
    arreglo (n, 12) float32 = posición, radio, fuerza, velocidad guía, intensidad, burbujas."""
    o = obj.miauyogurt
    ev = obj.evaluated_get(depsgraph)
    try:
        me = ev.to_mesh()
    except Exception:
        return None
    try:
        n = len(me.vertices)
        if n == 0:
            return None
        co = np.empty(n * 3, dtype=np.float32)
        me.vertices.foreach_get("co", co)
        co = co.reshape(-1, 3)
        m = np.array(ev.matrix_world, dtype=np.float32)
        rot = m[:3, :3]
        # los radios siguen la escala del objeto
        scale = float(np.cbrt(abs(np.linalg.det(rot)))) or 1.0
        out = np.zeros((n, 12), dtype=np.float32)
        out[:, 0:3] = co @ rot.T + m[:3, 3]
        rad = _named(me, A_RADIUS, "F", n)
        out[:, 3] = (rad * scale) if rad is not None else o.field_radius
        force = _named(me, A_FORCE, "V", n)
        if force is not None:
            out[:, 4:7] = (force @ rot.T) * o.field_scale
        else:
            out[:, 4:7] = np.array(o.field_force, dtype=np.float32) * o.field_scale
        vel = _named(me, A_VEL, "V", n)
        if vel is not None:
            out[:, 7:10] = vel @ rot.T
            st = _named(me, A_STRENGTH, "F", n)
            out[:, 10] = (st if st is not None else o.field_strength) * o.field_scale
        bub = _named(me, A_BUBBLES, "F", n)
        if bub is not None:
            out[:, 11] = bub
        return out[np.isfinite(out).all(axis=1)]
    finally:
        ev.to_mesh_clear()


# --------------------------------------------------------------------------
# Recolección de la escena
# --------------------------------------------------------------------------

def world_tris(obj, depsgraph):
    ev = obj.evaluated_get(depsgraph)
    me = ev.to_mesh()
    try:
        me.calc_loop_triangles()
        nv = len(me.vertices)
        nt = len(me.loop_triangles)
        if nv == 0 or nt == 0:
            return b""
        co = np.empty(nv * 3, dtype=np.float32)
        me.vertices.foreach_get("co", co)
        co = co.reshape(-1, 3)
        m = np.array(ev.matrix_world, dtype=np.float32)
        w = co @ m[:3, :3].T + m[:3, 3]
        idx = np.empty(nt * 3, dtype=np.int32)
        me.loop_triangles.foreach_get("vertices", idx)
        return np.ascontiguousarray(w[idx], dtype="<f4").tobytes()
    finally:
        ev.to_mesh_clear()


AXES = {"POS_X": (1, 0, 0), "NEG_X": (-1, 0, 0), "POS_Y": (0, 1, 0),
        "NEG_Y": (0, -1, 0), "POS_Z": (0, 0, 1), "NEG_Z": (0, 0, -1)}


def mat_cols(m):
    """Matriz de Blender -> 16 floats por columnas (glam)."""
    return [float(m[r][c]) for c in range(4) for r in range(4)]


def is_closed(obj, depsgraph):
    ev = obj.evaluated_get(depsgraph)
    me = ev.to_mesh()
    try:
        me.calc_loop_triangles()
        nt = len(me.loop_triangles)
        if nt == 0:
            return False
        idx = np.empty(nt * 3, dtype=np.int64)
        me.loop_triangles.foreach_get("vertices", idx)
        t = idx.reshape(-1, 3)
        e = np.sort(np.concatenate([t[:, [0, 1]], t[:, [1, 2]], t[:, [2, 0]]]), axis=1)
        _, counts = np.unique(e[:, 0] * (len(me.vertices) + 1) + e[:, 1], return_counts=True)
        # "casi cerrada" (como Suzanne, con huecos en los ojos) cuenta como sólida
        return bool(np.mean(counts != 2) <= 0.1)
    finally:
        ev.to_mesh_clear()


def looks_animated(obj):
    o = obj
    while o is not None:
        if (o.animation_data and (o.animation_data.action or o.animation_data.drivers)) or o.constraints:
            return True
        if any(m.type in {"ARMATURE", "CLOTH", "SOFT_BODY", "MESH_CACHE", "MESH_SEQUENCE_CACHE", "NODES"} for m in getattr(o, "modifiers", [])):
            return True
        o = o.parent
    sk = getattr(getattr(obj, "data", None), "shape_keys", None)
    return bool(sk and sk.animation_data)


DEFORMERS = {"ARMATURE", "CLOTH", "SOFT_BODY", "MESH_CACHE", "MESH_SEQUENCE_CACHE", "NODES", "LATTICE", "CURVE",
             "HOOK", "SIMPLE_DEFORM", "WAVE", "DISPLACE", "SHRINKWRAP", "SURFACE_DEFORM", "MESH_DEFORM", "CAST",
             "WARP", "LAPLACIANDEFORM", "CORRECTIVE_SMOOTH", "OCEAN", "BUILD", "EXPLODE", "DYNAMIC_PAINT", "FLUID"}


def is_rigid(obj):
    """¿La malla solo se mueve con la matriz del objeto (sin deformarse)?"""
    if any(m.type in DEFORMERS for m in obj.modifiers):
        return False
    if any(m.show_viewport and getattr(m, "animation_data", None) for m in obj.modifiers):
        return False
    data = obj.data
    if getattr(data, "shape_keys", None) or getattr(data, "animation_data", None):
        return False
    # un modificador con propiedades animadas cambia la malla cuadro a cuadro
    ad = obj.animation_data
    if ad and ad.action:
        try:
            for fc in ad.action.fcurves:
                if fc.data_path.startswith("modifiers"):
                    return False
        except Exception:
            if obj.modifiers:
                return False
    if ad and any(d.data_path.startswith("modifiers") for d in ad.drivers):
        return False
    return True


def local_tris(obj, depsgraph):
    """Triángulos de la malla evaluada en espacio local del objeto."""
    ev = obj.evaluated_get(depsgraph)
    me = ev.to_mesh()
    try:
        me.calc_loop_triangles()
        nv, nt = len(me.vertices), len(me.loop_triangles)
        if nv == 0 or nt == 0:
            return b""
        co = np.empty(nv * 3, dtype=np.float32)
        me.vertices.foreach_get("co", co)
        idx = np.empty(nt * 3, dtype=np.int32)
        me.loop_triangles.foreach_get("vertices", idx)
        return np.ascontiguousarray(co.reshape(-1, 3)[idx], dtype="<f4").tobytes()
    finally:
        ev.to_mesh_clear()


def domain_cells(s, preview=False):
    """(celda final, celda de esta simulación, resolución de esta simulación, tamaño)."""
    lo, hi = world_bounds(s.domain)
    size = np.maximum(hi - lo, 1e-4)
    longest = float(size.max())
    res = s.resolution
    if preview:
        res = max(16, int(round(res * s.preview_scale)))
    return longest / max(s.resolution, 1), longest / res, res, size


def world_bounds(obj):
    m = obj.matrix_world
    pts = np.array([tuple(m @ Vector(c)) for c in obj.bound_box])
    return pts.min(axis=0), pts.max(axis=0)


def material_kwargs(g):
    """Material de la escena o de una fuente, como argumentos para el solver."""
    return dict(density=g.density, shear_modulus=g.shear_modulus, yield_stress=g.yield_stress,
                consistency=g.consistency, flow_index=g.flow_index, relax_time=g.relax_time,
                cohesion=g.cohesion, friction=g.friction, stickiness=g.stickiness, adhesion=g.adhesion,
                flip=g.flip, color=tuple(g.color))


def scene_roles(scene):
    s = settings(scene)
    return [o for o in scene.objects if o.type == "MESH" and o != s.result and o != s.foam_result and o != s.domain
            and o.miauyogurt.role != "NONE"]


def extra_grids(scene):
    """Rejillas opcionales que pedirá la simulación (para estimar la memoria)."""
    s = settings(scene)
    objs = scene_roles(scene)
    n = 0
    if s.vorticity > 0.0:
        n += 1
    if s.volume or s.foam or s.flip > 0.0 or any(o.miauyogurt.own_material and o.miauyogurt.flip > 0.0 for o in objs):
        n += 1
    multi = any(o.miauyogurt.role == "SOURCE" and (o.miauyogurt.own_material or o.miauyogurt.visc_scale != 1.0
                                                   or o.miauyogurt.yield_scale != 1.0) for o in objs)
    if multi and s.diffusion > 0.0:
        n += 1
    if any(o.miauyogurt.role == "FIELD" for o in objs):
        n += 2
    return n


def _has_size(obj, depsgraph):
    m = obj.evaluated_get(depsgraph).matrix_world
    return abs(m.to_3x3().determinant()) > 1e-12


def source_sample_frame(context, obj, lo, hi):
    """Cuadro en el que se toma la forma de una fuente animada: su primer cuadro de emisión,
    o el primero después en que tiene tamaño y toca el dominio (si arranca con escala 0
    o fuera, y entra después)."""
    scene = context.scene
    o = obj.miauyogurt
    first = min(max(o.frame_start, scene.frame_start), scene.frame_end)
    last = min(scene.frame_end, first + 2000)
    touching = None
    for f in range(first, last + 1):
        scene.frame_set(f)
        dg = context.evaluated_depsgraph_get()
        if not _has_size(obj, dg):
            continue
        t = world_tris(obj, dg)
        if t:
            w = np.frombuffer(t, dtype="<f4").reshape(-1, 3)
            a, b = w.min(axis=0), w.max(axis=0)
            if np.all(a >= lo) and np.all(b <= hi):
                return f  # entera dentro
            if touching is None and np.all(b >= lo) and np.all(a <= hi):
                touching = f
    return touching if touching is not None else first


def explain_empty_source(obj, tris, spacing, preview, lo, hi, depsgraph):
    """Por qué una fuente no dio partículas, en palabras."""
    name = obj.name
    if not tris:
        return f"La fuente '{name}' no tiene caras en el cuadro en que empieza (¿escala 0 u oculta?)"
    w = np.frombuffer(tris, dtype="<f4").reshape(-1, 3)
    a, b = w.min(axis=0), w.max(axis=0)
    if not obj.miauyogurt.animated and (np.any(b < lo) or np.any(a > hi)):
        return f"La fuente '{name}' está fuera del dominio"
    if not is_closed(obj, depsgraph):
        return f"La fuente '{name}' no es una malla cerrada: no tiene interior que llenar"
    size = float((b - a).min())
    donde = " en la vista previa" if preview else ""
    return (f"La fuente '{name}' mide {size * 100:.1f} cm y las partículas van cada {spacing * 100:.1f} cm{donde}: "
            f"no cabe ninguna. Agrándala o sube la resolución" + (" (o la escala de vista previa)" if preview else ""))


SOURCE_WARNINGS = []


def backend_kwargs(s):
    if s.solver_backend == "SALVA":
        if not getattr(core, "HAS_SALVA", False):
            raise RuntimeError("Este módulo se compiló sin salva: elige el solver MPM")
        return {"backend": "SALVA"}
    return {}


def free_memory_mb():
    """Memoria que el sistema puede dar ahora mismo, en MB (None si no se sabe)."""
    try:
        if sys.platform == "win32":
            import ctypes

            class Status(ctypes.Structure):
                _fields_ = [("length", ctypes.c_ulong), ("load", ctypes.c_ulong)] + [
                    (n, ctypes.c_ulonglong) for n in ("total", "avail", "ptotal", "pavail", "vtotal", "vavail", "ext")]
            st = Status()
            st.length = ctypes.sizeof(st)
            if ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(st)):
                return st.avail / 1048576.0
            return None
        with open("/proc/meminfo") as f:
            for line in f:
                if line.startswith("MemAvailable:"):
                    return int(line.split()[1]) / 1024.0
    except Exception:
        pass
    return None


def memory_needed_mb(scene, size, res):
    """Memoria fija de la simulación (sin contar partículas)."""
    moving = any(o.miauyogurt.role == "COLLIDER" and o.miauyogurt.animated for o in scene_roles(scene))
    return core.estimate_memory_mb(tuple(map(float, size)), res, moving, settings(scene).surface_tension > 0.0,
                                   extra_grids(scene))


def check_domain(scene):
    """Por qué el dominio no sirve, o None."""
    dom = settings(scene).domain
    if dom is None:
        return "Falta el dominio: selecciona una caja y pulsa 'Dominio'"
    if scene.objects.get(dom.name) != dom:
        return f"El dominio '{dom.name}' ya no está en la escena: elige otra caja"
    lo, hi = world_bounds(dom)
    if dom.type != "MESH" or not np.isfinite(hi - lo).all() or float((hi - lo).min()) < 1e-4:
        return f"El dominio '{dom.name}' tiene que ser una caja con volumen"
    return None


def prepare_sim(context, preview):
    """Crea el solver con lo que hay en la escena. Pase lo que pase, la línea de tiempo
    vuelve a donde estaba."""
    global _BUSY
    scene = context.scene
    bad = check_domain(scene)
    if bad:
        raise RuntimeError(bad)
    frame0, was = scene.frame_current, _BUSY
    _BUSY = "BAKE"  # que recorrer la línea de tiempo no cargue ni malle la caché en cada cuadro
    try:
        return _prepare_sim(context, preview)
    finally:
        try:
            scene.frame_set(frame0)
        finally:
            _BUSY = was


def _prepare_sim(context, preview):
    """El dominio, las fuentes, los colisionadores y los campos de la escena.
    Los objetos animados se leen cuadro a cuadro antes de simular."""
    scene = context.scene
    s = settings(scene)
    scene.frame_set(scene.frame_start)
    depsgraph = context.evaluated_depsgraph_get()
    lo, hi = world_bounds(s.domain)
    dx_final, _dx, res, _size = domain_cells(s, preview)
    migrate_scene(scene)
    grav = tuple(scene.gravity) if scene.use_gravity else (0.0, 0.0, 0.0)
    core.request_cancel(False)
    need, free = memory_needed_mb(scene, _size, res), free_memory_mb()
    if free is not None and need > 0.9 * free:
        # sin esto, el sistema mata a Blender al quedarse sin memoria
        raise RuntimeError(f"No cabe en la memoria: pide {need / 1024:.1f} GB y hay {free / 1024:.1f} GB libres. "
                           f"Baja la resolución o achica el dominio")
    sim = native(
        core.Solver, tuple(map(float, lo)), tuple(map(float, hi - lo)), res,
        sound_speed=s.sound_speed, gravity=grav, cfl=s.cfl, threads=s.threads, impact_damping=s.impact_damping,
        surface_tension=s.surface_tension, adaptive_sound=s.adaptive_sound,
        # la vista previa usa la celda del final para las capas pegadas a las paredes
        ref_cell=dx_final if preview else 0.0,
        volume_time=s.volume_time if s.volume else 0.0,
        diffusion=s.diffusion * 1.0e-6, skin=s.contact_gap,
        noise=s.noise, vorticity=5.0 * s.vorticity,
        **material_kwargs(s), **backend_kwargs(s))
    if s.foam:
        sim.set_foam(enabled=True, rate=s.foam_rate, min_speed=s.foam_min_speed, max_speed=s.foam_max_speed,
                     trapped=s.foam_trapped, crest=s.foam_crest, lifetime=s.foam_lifetime,
                     buoyancy=s.foam_buoyancy, drag=s.foam_drag, max_particles=s.foam_max * 1000)

    n_src = n_col = n_pts = 0
    spacing = sim.spacing()
    SOURCE_WARNINGS.clear()
    if s.solver_backend == "SALVA":
        off = [n for n, on in (("conservar volumen (DFSPH ya es incompresible)", s.volume),
                               ("elasticidad", any(m.shear_modulus > 0 and m.relax_time > 0.5
                                                   for m in [s] + [o.miauyogurt for o in scene_roles(scene)
                                                                   if o.miauyogurt.role == "SOURCE" and o.miauyogurt.own_material])))
               if on]
        if off:
            SOURCE_WARNINGS.append("El solver SPH no usa: " + ", ".join(off))
    movers = []   # (obj, id, rígido)
    moving_src = []  # (obj, id)
    fields = []
    for obj in scene_roles(scene):
        o = obj.miauyogurt
        if o.role == "FIELD":
            fields.append(obj)
            continue
        if not o.animated and looks_animated(obj):
            o.animated = True  # se animó después de asignarle el rol
        tris = world_tris(obj, depsgraph)
        if not tris and not o.animated:
            if o.role == "SOURCE":
                raise RuntimeError(explain_empty_source(obj, tris, spacing, preview, lo, hi, depsgraph))
            continue
        if o.role == "COLLIDER":
            kw = dict(margin=o.col_margin, narrow=o.narrow)
            if o.col_override:
                kw.update(friction=o.col_friction, stickiness=o.col_stickiness, adhesion=o.col_adhesion)
            if o.animated:
                rigid = is_rigid(obj)
                if rigid:
                    cid = sim.add_moving_collider(thin=o.thin, local_tris=local_tris(obj, depsgraph), **kw)
                else:
                    cid = sim.add_moving_collider(thin=o.thin, **kw)
                movers.append((obj, cid, rigid))
            else:
                sim.add_collider(tris, closed=not o.thin, **kw)
            n_col += 1
        else:
            mw = obj.matrix_world.copy()
            start = o.frame_start
            if o.animated:
                # la forma se toma cuando empieza a emitir (no siempre en el primer cuadro)
                f_s = source_sample_frame(context, obj, lo, hi)
                if f_s != scene.frame_start:
                    dg_s = context.evaluated_depsgraph_get()
                    tris = world_tris(obj, dg_s)
                    mw = obj.evaluated_get(dg_s).matrix_world.copy()
                    start = max(start, f_s)
                    scene.frame_set(scene.frame_start)
                    depsgraph = context.evaluated_depsgraph_get()
            if tris:
                w = np.frombuffer(tris, dtype="<f4").reshape(-1, 3)
                if np.any(w.max(axis=0) < lo) or np.any(w.min(axis=0) > hi):
                    if not o.animated:
                        raise RuntimeError(f"La fuente '{obj.name}' está fuera del dominio")
                    SOURCE_WARNINGS.append(f"'{obj.name}' no entra al dominio en ningún cuadro: no soltará nada")
                if float(np.prod((w.max(axis=0) - w.min(axis=0)) / spacing, dtype=np.float64)) > 3.0e8:
                    raise RuntimeError(f"La fuente '{obj.name}' es enorme para esta resolución: "
                                       f"achícala o baja la resolución")
            fluid = -1
            if o.own_material:
                try:
                    fluid = sim.add_material(**material_kwargs(o))
                except ValueError:
                    raise RuntimeError(f"Demasiados fluidos distintos: caben {core.MAX_FLUIDS} "
                                       f"(contando el de la escena). Sobra el de '{obj.name}'")
            axis = AXES.get(o.launch_axis, (0.0, 0.0, 0.0))
            try:
                sid, n = sim.add_source(
                    tris, velocity=tuple(o.velocity), start=start,
                    end=max(o.frame_end, start), inflow=(o.source_type == "INFLOW"),
                    matrix=mat_cols(mw), direction=axis,
                    speed=o.launch_speed if o.launch_axis != "NONE" else 0.0,
                    spread=o.launch_spread, inherit=o.inherit if o.animated else 0.0,
                    viscosity=o.visc_scale, yield_scale=o.yield_scale, fluid=fluid)
            except ValueError as e:
                raise RuntimeError(str(e))
            if n == 0:
                raise RuntimeError(explain_empty_source(obj, tris, spacing, preview, lo, hi, depsgraph))
            if n < 30:
                SOURCE_WARNINGS.append(f"'{obj.name}' solo da {n} partículas: se verá como gotitas sueltas "
                                       f"(agrándala o sube la resolución)")
            n_pts += n
            n_src += 1
            if o.animated:
                moving_src.append((obj, sid))
    if n_src == 0 or n_pts == 0:
        raise RuntimeError("No hay fuentes: marca al menos un objeto como Fuente")

    # leer la animación: un cuadro extra al final para la velocidad del último
    if movers or moving_src or fields:
        # el mallador no hace falta mientras se recorre la línea de tiempo
        mods = [m for r in (s.result, s.foam_result) if r for m in r.modifiers if m.type == "NODES"]
        was = [m.show_viewport for m in mods]
        for m in mods:
            m.show_viewport = False
        try:
            for f in range(scene.frame_start, scene.frame_end + 2):
                scene.frame_set(f)
                dg = context.evaluated_depsgraph_get()
                for obj, cid, rigid in movers:
                    if rigid:
                        sim.set_collider_matrix(cid, f, mat_cols(obj.evaluated_get(dg).matrix_world))
                        continue
                    # vacío = en ese cuadro el objeto no tiene caras: deja de chocar
                    sim.set_collider_pose(cid, f, world_tris(obj, dg))
                for obj, sid in moving_src:
                    sim.set_source_pose(sid, f, mat_cols(obj.evaluated_get(dg).matrix_world))
                # los campos: un cuadro vacío apaga el campo cuando deja de actuar
                pts = [p for p in (field_points(obj, dg) for obj in fields
                                   if obj.miauyogurt.field_start <= f <= obj.miauyogurt.field_end) if p is not None and len(p)]
                data = np.ascontiguousarray(np.concatenate(pts), dtype="<f4").tobytes() if pts else b""
                sim.add_field_frame(f, data)
        finally:
            for m, w in zip(mods, was):
                m.show_viewport = w
    return sim, res, n_src, n_col


# --------------------------------------------------------------------------
# Operadores
# --------------------------------------------------------------------------

class MIAUYOGURT_OT_set_role(bpy.types.Operator):
    bl_idname = "miauyogurt.set_role"
    bl_label = "Asignar rol"
    bl_description = "Marca los objetos seleccionados"
    bl_options = {"REGISTER", "UNDO"}
    role: EnumProperty(items=[("DOMAIN", "Dominio", ""), ("SOURCE", "Fuente", ""),
                              ("COLLIDER", "Colisionador", ""), ("FIELD", "Campo", ""), ("NONE", "Ninguno", "")])

    def execute(self, context):
        s = settings(context.scene)
        if self.role == "DOMAIN":
            obj = context.active_object
            if obj is None or obj.type != "MESH":
                self.report({"ERROR"}, "Selecciona una caja (una malla)")
                return {"CANCELLED"}
            s.domain = obj
            obj.display_type = "WIRE"
            obj.hide_render = True
            return {"FINISHED"}
        dg = context.evaluated_depsgraph_get()
        for obj in context.selected_objects:
            if obj.type != "MESH" or obj == s.result or obj == s.foam_result:
                continue
            obj.miauyogurt.role = self.role
            if self.role in {"SOURCE", "COLLIDER"}:
                obj.miauyogurt.animated = looks_animated(obj)
            if self.role == "COLLIDER":
                obj.miauyogurt.thin = not is_closed(obj, dg)
            if self.role in {"SOURCE", "FIELD"}:
                obj.display_type = "WIRE"
                obj.hide_render = True
            if self.role == "SOURCE":
                obj.show_axis = True  # para ver hacia dónde dispara
        return {"FINISHED"}


class MIAUYOGURT_OT_add_field(bpy.types.Operator):
    bl_idname = "miauyogurt.add_field"
    bl_label = "Añadir campo de nodos"
    bl_description = ("Crea un objeto con un modificador de Geometry Nodes que controla el fluido. "
                      "El grupo de nodos queda en el archivo para modificarlo o hacer los tuyos")
    bl_options = {"REGISTER", "UNDO"}
    kind: EnumProperty(items=[
        ("PATH", "Seguir curva", "El líquido sigue el camino de una curva (la activa, si hay)"),
        ("BOIL", "Hervir", "Borbotones y burbujas desde una superficie (la malla activa, si hay)"),
        ("VORTEX", "Remolino", "Gira alrededor del eje Z del objeto"),
        ("PUSH", "Empujar", "La malla activa empuja al fluido (viento, chorro, atracción)"),
    ])

    def execute(self, context):
        scene = context.scene
        act = context.active_object
        try:
            ng = FIELD_BUILDERS[self.kind]()
        except Exception as e:
            self.report({"ERROR"}, f"No se pudo crear el grupo de nodos: {e}")
            return {"CANCELLED"}
        if self.kind == "PUSH" and act is not None and act.type == "MESH" and act.miauyogurt.role in {"NONE", "FIELD"}:
            obj = act  # la propia malla hace de campo
        else:
            me = bpy.data.meshes.new(ng.name.split(": ")[-1])
            if self.kind == "PUSH":
                me.from_pydata([(-0.1, -0.1, 0), (0.1, -0.1, 0), (0.1, 0.1, 0), (-0.1, 0.1, 0)], [], [(0, 1, 2, 3)])
            obj = bpy.data.objects.new(me.name, me)
            scene.collection.objects.link(obj)
            obj.location = scene.cursor.location if self.kind in {"VORTEX", "PUSH"} else (0, 0, 0)
        obj.miauyogurt.role = "FIELD"
        obj.display_type = "WIRE"
        obj.hide_render = True
        obj.miauyogurt.field_start = scene.frame_start
        obj.miauyogurt.field_end = scene.frame_end
        mod = obj.modifiers.new(ng.name.split(": ")[-1], "NODES")
        mod.node_group = ng
        if act is not None and act != obj:
            if self.kind == "PATH" and act.type == "CURVE":
                set_mod_input(mod, "Curva", act)
            elif self.kind == "BOIL" and act.type == "MESH":
                set_mod_input(mod, "Superficie", act)
        for o in context.selected_objects:
            o.select_set(False)
        obj.select_set(True)
        context.view_layer.objects.active = obj
        return {"FINISHED"}


class BakeRun:
    """El horneado, cuadro a cuadro: lo usan el operador (con interfaz) y las pruebas sin ella.
    Todo lo que necesita se anota al empezar: cambiar de escena, el rango de cuadros o la carpeta
    a mitad del horneado no lo desvía."""

    def __init__(self, context, preview):
        scene = context.scene
        s = settings(scene)
        self.scene_name, self.preview = scene.name, preview
        self.sim, self.res, self.n_src, self.n_col = prepare_sim(context, preview)
        self.kind = "PREVIEW" if preview else "FINAL"
        self.spacing = start_cache(scene, self.sim, self.kind, self.res)
        self.dir = cache_path(scene, self.kind)
        ensure_result(scene, self.spacing)
        if s.foam:
            ensure_foam_result(scene, self.spacing)
        s.show_cache = self.kind
        self.frame_start = self.frame = scene.frame_start
        self.frame_end = scene.frame_end
        self.frame_dt = scene.render.fps_base / scene.render.fps
        self.substeps = 0
        self.last_ms = 0.0
        self.prev = None  # el cuadro anterior, para el suavizado en el tiempo
        self.mesh_error = None

    @property
    def scene(self):
        """Se busca por nombre: un deshacer cambia los datos de sitio y la referencia vieja no vale."""
        return bpy.data.scenes.get(self.scene_name)

    def step(self):
        """Simula el cuadro en curso (se puede llamar desde otro hilo)."""
        t = time.perf_counter()
        self.substeps = native(self.sim.step_frame, self.frame, self.frame_dt)
        self.last_ms = (time.perf_counter() - t) * 1000.0

    def save(self):
        """Guarda el cuadro simulado; devuelve sus datos."""
        return save_frame(self.sim, os.path.join(self.dir, f"{self.frame:05d}.bin"))

    def mesh_job(self, d):
        """Lo que hace falta para mallar este cuadro en otro hilo, o None si no se malla al hornear."""
        scene = self.scene
        prev, self.prev = self.prev, d
        if scene is None or self.preview:
            return None
        s = settings(scene)
        if not s.mesh_on_bake or s.mesh_method not in SOLVER_MESHES:
            return None
        params = surf_params(s)
        return (os.path.join(self.dir, "surf", f"{self.frame:05d}.mym"), surf_key(params, self.spacing), d,
                self.spacing, params, prev)

    def mesh(self, job):
        """Malla un cuadro. Si falla, la simulación sigue: la malla se puede rehacer después."""
        try:
            build_surface_file(*job)
        except BaseException as e:
            self.mesh_error = e
            print("MiauYogurt: no se pudo mallar un cuadro:", e)


class Worker:
    """Una tarea en otro hilo. No guarda nada de Blender: sigue siendo válida aunque el operador
    desaparezca (al abrir otro archivo, por ejemplo)."""

    def __init__(self, fn):
        self.error = None

        def work():
            try:
                fn()
            except BaseException as e:  # un fallo interno de Rust llega como PanicException, que no es Exception
                self.error = e

        self.thread = threading.Thread(target=work, daemon=True)
        self.thread.start()

    def alive(self):
        return self.thread.is_alive()


def redraw(*types):
    wm = bpy.context.window_manager
    for win in wm.windows if wm else ():
        for area in win.screen.areas:
            if not types or area.type in types:
                area.tag_redraw()


class MIAUYOGURT_OT_bake(bpy.types.Operator):
    bl_idname = "miauyogurt.bake"
    bl_label = "Hornear"
    bl_description = "Simula el rango de cuadros y guarda la caché (Esc para detener)"
    preview: BoolProperty(default=False)

    _timer = None
    _job = None
    _cancel = False
    _last = False
    _last_ui = 0.0

    def _begin(self, context):
        """Comprueba y prepara. Devuelve el horneado, o None si no se puede (ya avisado)."""
        scene = context.scene
        if core is None:
            self.report({"ERROR"}, "No cargó el módulo nativo: " + CORE_ERROR)
        elif _BUSY:
            self.report({"WARNING"}, "Ya se está horneando o mallando: espera a que termine")
        elif not bpy.app.background and rendering():
            self.report({"WARNING"}, "Espera a que termine el render")
        elif scene.frame_end < scene.frame_start:
            self.report({"ERROR"}, "El rango de cuadros está vacío")
        else:
            try:
                run = BakeRun(context, self.preview)
            except (RuntimeError, MemoryError, ValueError) as e:
                self.report({"ERROR"}, str(e) or "No se pudo preparar la simulación (¿memoria insuficiente?)")
                return None
            except OSError as e:
                self.report({"ERROR"}, f"No se puede escribir en la carpeta de caché: {e}")
                return None
            for w in SOURCE_WARNINGS:
                self.report({"WARNING"}, w)
            if not bpy.data.filepath and settings(scene).cache_dir.startswith("//"):
                self.report({"WARNING"}, "El archivo no está guardado: la simulación se perderá al cerrar Blender. "
                                         "Guárdalo antes del horneado final")
            return run
        return None

    def execute(self, context):
        """Sin interfaz (scripts, `blender -b`): hornea de un tirón y espera."""
        global _BUSY
        run = self._begin(context)
        if run is None:
            return {"CANCELLED"}
        _BUSY = "BAKE"
        try:
            while True:
                run.step()
                job = run.mesh_job(run.save())
                if job is not None:
                    run.mesh(job)
                if run.frame >= run.frame_end:
                    break
                run.frame += 1
        except (OSError, RuntimeError, ValueError) as e:
            self.report({"ERROR"}, f"Error en el cuadro {run.frame}: {e}")
            return {"CANCELLED"}
        finally:
            _BUSY = None
        refresh_result(context.scene)
        return {"FINISHED"}

    def invoke(self, context, event):
        global _BUSY
        run = self._begin(context)
        if run is None:
            return {"CANCELLED"}
        self.run = run
        self._cancel = self._last = False
        _BUSY = "BAKE"
        self.t0 = time.perf_counter()
        settings(context.scene).status = (
            f"{'Vista previa' if self.preview else 'Final'}: {run.n_src} fuente(s), {run.n_col} colisionador(es), "
            f"resolución {run.res} · {run.sim.memory_mb():.0f} MB")
        self._job = Worker(run.step)
        wm = context.window_manager
        self._timer = wm.event_timer_add(0.02, window=context.window)
        wm.modal_handler_add(self)
        wm.progress_begin(run.frame_start, run.frame_end)
        return {"RUNNING_MODAL"}

    def _stop(self, context):
        """Suelta el temporizador, la memoria de la simulación y el estado de ocupado."""
        global _BUSY
        _BUSY = None
        self.run = None
        core.request_cancel(False)
        wm = context.window_manager
        if self._timer:
            wm.event_timer_remove(self._timer)
            self._timer = None
        wm.progress_end()

    def cancel(self, context):
        """Blender cierra el operador (se abrió otro archivo o se cierra el programa)."""
        core.request_cancel(True)
        if self._job:
            self._job.thread.join(20.0)
        self._stop(context)

    def _finish(self, context, msg, level="INFO"):
        scene = self.run.scene
        if self.run.mesh_error is not None:
            msg += f" · algunas mallas fallaron ({self.run.mesh_error}); usa 'Generar mallas'"
            level = "WARNING" if level == "INFO" else level
        self._stop(context)
        if scene is not None:
            settings(scene).status = msg
            refresh_result(scene)
        redraw()
        self.report({level}, msg)

    def modal(self, context, event):
        if event.type == "ESC" and event.value == "PRESS":
            self._cancel = True
            core.request_cancel(True)  # corta el cuadro en curso en el siguiente subpaso
            return {"RUNNING_MODAL"}
        if event.type != "TIMER":
            return {"PASS_THROUGH"}
        run = self.run
        scene = run.scene
        if scene is None:  # borraron o renombraron la escena
            self._cancel = True
            core.request_cancel(True)
        if self._job.alive():
            # cuadros largos: mostrar el avance dentro del cuadro
            now = time.perf_counter()
            if scene is not None and not self._last and now - self._last_ui > 0.5:
                self._last_ui = now
                settings(scene).status = (f"Cuadro {run.frame}/{run.frame_end} · "
                                          f"simulando {core.progress() * 100:.0f} %")
                redraw("VIEW_3D")
            return {"PASS_THROUGH"}
        if self._last:  # solo faltaba la malla del último cuadro
            return self._done(context)
        if self._job.error is not None:
            self._finish(context, f"Error en el cuadro {run.frame}: {self._job.error}", "ERROR")
            return {"CANCELLED"}
        if self._cancel:
            # el cuadro interrumpido quedó a medias: no se guarda
            done = run.frame - run.frame_start
            self._finish(context, f"Detenido: guardado hasta el cuadro {run.frame - 1}" if done
                         else "Detenido antes de terminar el primer cuadro", "WARNING")
            return {"CANCELLED"}

        # guardar el cuadro recién simulado
        try:
            d = run.save()
        except OSError as e:
            self._finish(context, f"No se pudo escribir la caché: {e}", "ERROR")
            return {"CANCELLED"}
        s = settings(scene)
        if s.follow and s.result and not rendering():
            show_frame(scene, d)
            scene.frame_current = run.frame
        context.window_manager.progress_update(run.frame)
        done = run.frame - run.frame_start + 1
        left = (time.perf_counter() - self.t0) / done * (run.frame_end - run.frame)
        foam = f" · {len(d['fpos']):,} de espuma" if d.get("fpos") is not None else ""
        s.status = (f"Cuadro {run.frame}/{run.frame_end} · {len(d['pos']):,} partículas{foam} · "
                    f"{run.substeps} subpasos · {run.last_ms / 1000:.2f} s · faltan ~{left / 60:.1f} min")
        redraw("VIEW_3D", "PROPERTIES")

        job = run.mesh_job(d)
        if run.frame >= run.frame_end:
            if job is None:
                return self._done(context)
            self._last = True
            s.status = "Mallando el último cuadro"
            self._job = Worker(lambda: run.mesh(job))
            return {"PASS_THROUGH"}
        run.frame += 1

        def work():
            if job is not None:
                run.mesh(job)
            run.step()

        self._job = Worker(work)
        return {"PASS_THROUGH"}

    def _done(self, context):
        run = self.run
        mins = (time.perf_counter() - self.t0) / 60
        self._finish(context, f"Listo: {run.frame_end - run.frame_start + 1} cuadros en {mins:.1f} min")
        return {"FINISHED"}


class MIAUYOGURT_OT_build_meshes(bpy.types.Operator):
    bl_idname = "miauyogurt.build_meshes"
    bl_label = "Generar mallas"
    bl_description = ("Calcula y guarda la malla líquida de todos los cuadros de la caché que se muestra "
                      "(Esc para detener). Luego la reproducción y el render van directos")

    _timer = None
    _job = None

    def _begin(self, context):
        scene = context.scene
        s = settings(scene)
        if core is None:
            self.report({"ERROR"}, "No cargó el módulo nativo: " + CORE_ERROR)
            return False
        if _BUSY:
            self.report({"WARNING"}, "Ya se está horneando o mallando: espera a que termine")
            return False
        if s.mesh_method not in SOLVER_MESHES:
            self.report({"WARNING"}, "Este método de mallado lo hacen los nodos: no hay mallas que guardar")
            return False
        meta = read_meta(scene, s.show_cache)
        if not meta:
            self.report({"ERROR"}, "No hay caché que mallar")
            return False
        self.scene_name = scene.name
        self.dir = cache_path(scene, s.show_cache)
        self.spacing = meta["spacing"]
        self.params = surf_params(s)
        self.key = surf_key(self.params, self.spacing)
        self.frames = [f for f in range(scene.frame_start, scene.frame_end + 1)
                       if os.path.exists(os.path.join(self.dir, f"{f:05d}.bin"))]
        if not self.frames:
            self.report({"ERROR"}, "La caché está vacía")
            return False
        self.i = 0
        self.count = [0]
        self.t0 = time.perf_counter()
        return True

    def _task(self):
        """La tarea del cuadro en curso (sin nada de Blender)."""
        f, d_, key, spacing, params, count = (self.frames[self.i], self.dir, self.key, self.spacing, self.params,
                                              self.count)
        path = os.path.join(d_, "surf", f"{f:05d}.mym")
        src, before = os.path.join(d_, f"{f:05d}.bin"), os.path.join(d_, f"{f - 1:05d}.bin")

        def work():
            try:
                fresh = os.path.getmtime(path) >= os.path.getmtime(src) and load_surface(path, key) is not None
            except OSError:
                fresh = False
            if fresh:
                return
            d = load_frame(src)
            if d is None:
                return
            prev = load_frame(before) if params.get("temporal", 0.0) > 0.0 and os.path.exists(before) else None
            build_surface_file(path, key, d, spacing, params, prev)
            count[0] += 1

        return work

    def execute(self, context):
        """Sin interfaz: malla todo y espera."""
        if not self._begin(context):
            return {"CANCELLED"}
        try:
            for self.i in range(len(self.frames)):
                self._task()()
        except (OSError, RuntimeError, ValueError) as e:
            self.report({"ERROR"}, f"Error al mallar el cuadro {self.frames[self.i]}: {e}")
            return {"CANCELLED"}
        return {"FINISHED"}

    def invoke(self, context, event):
        global _BUSY
        if not self._begin(context):
            return {"CANCELLED"}
        _BUSY = "MESH"
        self._job = Worker(self._task())
        wm = context.window_manager
        self._timer = wm.event_timer_add(0.05, window=context.window)
        wm.modal_handler_add(self)
        wm.progress_begin(0, len(self.frames))
        return {"RUNNING_MODAL"}

    def cancel(self, context):
        global _BUSY
        _BUSY = None
        if self._job:
            self._job.thread.join(20.0)
        wm = context.window_manager
        if self._timer:
            wm.event_timer_remove(self._timer)
            self._timer = None
        wm.progress_end()

    def _end(self, context, msg, level="INFO"):
        self.cancel(context)
        scene = bpy.data.scenes.get(self.scene_name)
        if scene is not None:
            settings(scene).status = msg
            refresh_result(scene)
        redraw()
        self.report({level}, msg)

    def modal(self, context, event):
        if event.type == "ESC" and event.value == "PRESS":
            self._end(context, f"Mallas detenidas en el cuadro {self.frames[self.i]}", "WARNING")
            return {"CANCELLED"}
        if event.type != "TIMER" or self._job.alive():
            return {"PASS_THROUGH"}
        if self._job.error is not None:
            self._end(context, f"Error al mallar el cuadro {self.frames[self.i]}: {self._job.error}", "ERROR")
            return {"CANCELLED"}
        self.i += 1
        context.window_manager.progress_update(self.i)
        if self.i >= len(self.frames):
            self._end(context, f"Mallas listas: {self.count[0]} nuevas de {len(self.frames)} cuadros en "
                               f"{(time.perf_counter() - self.t0) / 60:.1f} min")
            return {"FINISHED"}
        el = time.perf_counter() - self.t0
        scene = bpy.data.scenes.get(self.scene_name)
        if scene is not None:
            settings(scene).status = (f"Mallando cuadro {self.frames[self.i]} · "
                                      f"faltan ~{el / self.i * (len(self.frames) - self.i) / 60:.1f} min")
        redraw("VIEW_3D", "PROPERTIES")
        self._job = Worker(self._task())
        return {"PASS_THROUGH"}


class MIAUYOGURT_OT_free(bpy.types.Operator):
    bl_idname = "miauyogurt.free"
    bl_label = "Borrar caché"
    bl_description = "Borra los cuadros simulados y sus mallas. No se puede deshacer"
    bl_options = {"REGISTER"}
    kind: EnumProperty(items=[("PREVIEW", "Vista previa", ""), ("FINAL", "Final", "")])

    @classmethod
    def poll(cls, context):
        return _BUSY is None

    def invoke(self, context, event):
        return context.window_manager.invoke_confirm(self, event)

    def execute(self, context):
        try:
            wipe_cache(cache_path(context.scene, self.kind), meta=True)
        except OSError as e:
            self.report({"ERROR"}, f"No se pudo borrar todo: {e}")
            return {"CANCELLED"}
        finally:
            refresh_result(context.scene)
        return {"FINISHED"}


class MIAUYOGURT_OT_reset_mesher(bpy.types.Operator):
    bl_idname = "miauyogurt.reset_mesher"
    bl_label = "Ajustar mallado a la caché"
    bl_description = "Pone radio, vóxel y cierre según la resolución horneada"

    def execute(self, context):
        s = settings(context.scene)
        meta = read_meta(context.scene, s.show_cache)
        if not meta:
            self.report({"ERROR"}, "No hay caché")
            return {"CANCELLED"}
        ensure_result(context.scene, meta["spacing"])
        if meta.get("foam"):
            ensure_foam_result(context.scene, meta["spacing"])
        refresh_result(context.scene)
        return {"FINISHED"}


class MIAUYOGURT_OT_use_material(bpy.types.Operator):
    bl_idname = "miauyogurt.use_material"
    bl_label = "Material según el tipo"
    bl_description = "Pone en el resultado un material de render acorde al tipo de fluido (crema, agua o slime)"
    bl_options = {"REGISTER", "UNDO"}

    def execute(self, context):
        s = settings(context.scene)
        obj = s.result
        mod = result_modifier(obj)
        if mod is None:
            self.report({"ERROR"}, "Todavía no hay resultado: simula primero")
            return {"CANCELLED"}
        mat = build_material(scene_look(s))
        if mat.name not in obj.data.materials:
            obj.data.materials.append(mat)
        set_mod_input(mod, "Material", mat)
        obj.update_tag()
        return {"FINISHED"}


# --------------------------------------------------------------------------
# Interfaz
# --------------------------------------------------------------------------

def draw_material(col_layout, g, scene_level):
    col_layout.prop(g, "preset")
    col_layout.prop(g, "color")
    col = col_layout.column(align=True)
    for p in ("yield_stress", "consistency", "flow_index", "shear_modulus", "relax_time", "density"):
        col.prop(g, p)
    col = col_layout.column(align=True)
    for p in ("stickiness", "adhesion", "cohesion", "friction"):
        col.prop(g, p)
    col_layout.prop(g, "flip")
    if scene_level:
        col_layout.prop(g, "surface_tension")
        r = col_layout.row(align=True)
        r.prop(g, "noise")
        r.prop(g, "vorticity")
    if g.yield_stress > 0.0:
        film = g.yield_stress / (g.density * 9.81) * 1000.0
        col_layout.label(text=f"Capa que sostiene una pared: ~{film:.1f} mm", icon="INFO")


class MIAUYOGURT_PT_main(bpy.types.Panel):
    bl_label = "MiauYogurt"
    bl_space_type = "VIEW_3D"
    bl_region_type = "UI"
    bl_category = "MiauYogurt"

    def draw(self, context):
        lay = self.layout
        s = settings(context.scene)
        if core is None:
            box = lay.box()
            box.alert = True
            box.label(text="No cargó el solver nativo", icon="ERROR")
            for i in range(0, min(len(CORE_ERROR), 240), 60):
                box.label(text=CORE_ERROR[i:i + 60])
        if UPD["state"] == "DONE":
            box = lay.box()
            box.alert = True
            box.label(text=f"Se instaló la {UPD['version']}: reinicia Blender", icon="FILE_REFRESH")
        col = lay.column(align=True)
        col.label(text="Escena")
        row = col.row(align=True)
        row.operator("miauyogurt.set_role", text="Dominio", icon="CUBE").role = "DOMAIN"
        row.operator("miauyogurt.set_role", text="Fuente", icon="MOD_FLUIDSIM").role = "SOURCE"
        row.operator("miauyogurt.set_role", text="Colisión", icon="MOD_PHYSICS").role = "COLLIDER"
        col.prop(s, "domain")
        obj = context.active_object
        if obj and obj.type == "MESH" and obj != s.domain and obj != s.result and obj != s.foam_result:
            o = obj.miauyogurt
            box = lay.box()
            box.label(text=obj.name, icon="OBJECT_DATA")
            box.prop(o, "role")
            if o.role == "COLLIDER":
                r = box.row(align=True)
                r.prop(o, "animated", toggle=True, icon="ANIM")
                r.prop(o, "thin", toggle=True)
                box.prop(o, "col_margin")
                box.prop(o, "narrow", icon="MOD_LENGTH")
                box.prop(o, "col_override")
                if o.col_override:
                    col = box.column(align=True)
                    col.prop(o, "col_friction")
                    col.prop(o, "col_stickiness")
                    col.prop(o, "col_adhesion")
            elif o.role == "SOURCE":
                box.prop(o, "source_type")
                r = box.row(align=True)
                r.prop(o, "frame_start")
                if o.source_type == "INFLOW":
                    r.prop(o, "frame_end")
                box.prop(o, "animated", toggle=True, icon="ANIM")
                sub = box.box()
                sub.label(text="Disparo", icon="FORCE_FORCE")
                sub.prop(o, "launch_axis")
                col = sub.column(align=True)
                col.active = o.launch_axis != "NONE"
                col.prop(o, "launch_speed")
                col.prop(o, "launch_spread")
                c2 = sub.column(align=True)
                c2.active = o.animated
                c2.prop(o, "inherit")
                sub.prop(o, "velocity")
                sub = box.box()
                sub.prop(o, "own_material", icon="MATFLUID")
                if o.own_material:
                    draw_material(sub, o, False)
                else:
                    col = sub.column(align=True)
                    col.prop(o, "visc_scale")
                    col.prop(o, "yield_scale")
            elif o.role == "FIELD":
                col = box.column(align=True)
                col.prop(o, "field_scale")
                r = col.row(align=True)
                r.prop(o, "field_start")
                r.prop(o, "field_end")
                sub = box.box()
                sub.label(text="Si los puntos no traen atributos:", icon="INFO")
                col = sub.column(align=True)
                col.prop(o, "field_radius")
                col.prop(o, "field_strength")
                sub.prop(o, "field_force")


class MIAUYOGURT_PT_material(bpy.types.Panel):
    bl_label = "Material"
    bl_space_type = "VIEW_3D"
    bl_region_type = "UI"
    bl_category = "MiauYogurt"
    bl_parent_id = "MIAUYOGURT_PT_main"

    def draw(self, context):
        draw_material(self.layout, settings(context.scene), True)


class MIAUYOGURT_PT_water(bpy.types.Panel):
    bl_label = "Agua, espuma y mezcla"
    bl_space_type = "VIEW_3D"
    bl_region_type = "UI"
    bl_category = "MiauYogurt"
    bl_parent_id = "MIAUYOGURT_PT_main"
    bl_options = {"DEFAULT_CLOSED"}

    def draw(self, context):
        lay = self.layout
        s = settings(context.scene)
        lay.prop(s, "volume")
        col = lay.column()
        col.active = s.volume
        col.prop(s, "volume_time")
        box = lay.box()
        box.prop(s, "foam", icon="MOD_OCEAN")
        if s.foam:
            col = box.column(align=True)
            col.prop(s, "foam_rate")
            col.prop(s, "foam_min_speed")
            col.prop(s, "foam_max_speed")
            col = box.column(align=True)
            col.prop(s, "foam_trapped")
            col.prop(s, "foam_crest")
            col.prop(s, "foam_lifetime")
            col = box.column(align=True)
            col.prop(s, "foam_buoyancy")
            col.prop(s, "foam_drag")
            col.prop(s, "foam_max")
        box = lay.box()
        box.label(text="Varios fluidos", icon="MATFLUID")
        box.prop(s, "diffusion")
        n = sum(1 for o in scene_roles(context.scene) if o.miauyogurt.role == "SOURCE" and o.miauyogurt.own_material)
        box.label(text=f"Fuentes con material propio: {n}" if n else "Marca 'Material propio' en una fuente")


class MIAUYOGURT_PT_fields(bpy.types.Panel):
    bl_label = "Control con Geometry Nodes"
    bl_space_type = "VIEW_3D"
    bl_region_type = "UI"
    bl_category = "MiauYogurt"
    bl_parent_id = "MIAUYOGURT_PT_main"
    bl_options = {"DEFAULT_CLOSED"}

    def draw(self, context):
        lay = self.layout
        col = lay.column(align=True)
        col.label(text="Añadir un campo ya hecho:")
        row = col.row(align=True)
        row.operator("miauyogurt.add_field", text="Seguir curva", icon="CURVE_PATH").kind = "PATH"
        row.operator("miauyogurt.add_field", text="Hervir", icon="FORCE_TURBULENCE").kind = "BOIL"
        row = col.row(align=True)
        row.operator("miauyogurt.add_field", text="Remolino", icon="FORCE_VORTEX").kind = "VORTEX"
        row.operator("miauyogurt.add_field", text="Empujar", icon="FORCE_WIND").kind = "PUSH"
        lay.operator("miauyogurt.set_role", text="La selección es un campo", icon="GEOMETRY_NODES").role = "FIELD"
        box = lay.box().column(align=True)
        box.label(text="Para hacer los tuyos: cualquier nube de", icon="INFO")
        box.label(text="vértices con estos atributos por punto:")
        box.label(text=f"{A_FORCE}  (vector, m/s²)")
        box.label(text=f"{A_VEL}  (vector, m/s)")
        box.label(text=f"{A_STRENGTH}  (número, 1/s)")
        box.label(text=f"{A_RADIUS}  (número, m)")
        box.label(text=f"{A_BUBBLES}  (número, por segundo)")
        fields = [o for o in scene_roles(context.scene) if o.miauyogurt.role == "FIELD"]
        if fields:
            lay.label(text="Campos en la escena: " + ", ".join(o.name for o in fields[:6]))


class MIAUYOGURT_PT_advanced(bpy.types.Panel):
    bl_label = "Avanzado"
    bl_space_type = "VIEW_3D"
    bl_region_type = "UI"
    bl_category = "MiauYogurt"
    bl_parent_id = "MIAUYOGURT_PT_material"
    bl_options = {"DEFAULT_CLOSED"}

    def draw(self, context):
        s = settings(context.scene)
        col = self.layout.column(align=True)
        for p in ("impact_damping", "contact_gap", "sound_speed", "cfl", "threads"):
            col.prop(s, p)
        self.layout.prop(s, "adaptive_sound")


class MIAUYOGURT_PT_bake(bpy.types.Panel):
    bl_label = "Simulación"
    bl_space_type = "VIEW_3D"
    bl_region_type = "UI"
    bl_category = "MiauYogurt"
    bl_parent_id = "MIAUYOGURT_PT_main"

    def draw(self, context):
        lay = self.layout
        scene = context.scene
        s = settings(scene)
        lay.prop(s, "cache_dir")
        if getattr(core, "HAS_SALVA", False):
            lay.prop(s, "solver_backend")
            if s.solver_backend == "SALVA":
                box = lay.box().column(align=True)
                box.label(text="SPH (salva): sin elasticidad; entre 7 y 25", icon="INFO")
                box.label(text="veces más lento que el MPM (medido)")
        col = lay.column(align=True)
        col.prop(s, "resolution")
        col.prop(s, "preview_scale")
        if s.domain:
            dx, dxp, resp, size = domain_cells(s, True)
            info = lay.box().column(align=True)
            info.label(text=f"Celda: {dx * 1000:.1f} mm (vista previa {dxp * 1000:.1f} mm)", icon="MESH_GRID")
            info.label(text=f"El fluido toca las caras a {0.25 * s.contact_gap / 0.5 * dx * 1000:.1f} mm")
            info.label(text=f"Pasa por aberturas desde ~{1.2 * dx * 1000:.0f} mm")
            info.label(text=f"Capas finas desde ~{0.5 * dx * 1000:.1f} mm de grosor")
            if core is not None:
                mem = memory_needed_mb(scene, size, s.resolution)
                memp = memory_needed_mb(scene, size, resp)
                row = info.row()
                row.alert = mem > 3000
                row.label(text=f"Memoria fija: {mem:.0f} MB (vista previa {memp:.0f} MB)", icon="MEMORY")
        r = lay.row(align=True)
        r.prop(scene, "frame_start", text="Desde")
        r.prop(scene, "frame_end", text="Hasta")
        lay.prop(s, "follow")
        col = lay.column(align=True)
        col.enabled = _BUSY is None
        col.scale_y = 1.3
        col.operator("miauyogurt.bake", text="Vista previa", icon="PLAY").preview = True
        col.operator("miauyogurt.bake", text="Hornear final", icon="RENDER_ANIMATION").preview = False
        if s.status:
            box = lay.box()
            for line in s.status.split(" · "):
                box.label(text=line)
            if _BUSY:
                box.label(text="Esc para detener", icon="INFO")
        r = lay.row(align=True)
        r.operator("miauyogurt.free", text="Borrar vista previa").kind = "PREVIEW"
        r.operator("miauyogurt.free", text="Borrar final").kind = "FINAL"


def draw_mod_inputs(col, mod, skip=()):
    props = getattr(mod, "properties", None)
    for item in mod.node_group.interface.items_tree:
        if (getattr(item, "in_out", None) == "INPUT" and item.socket_type != "NodeSocketGeometry"
                and item.name not in skip):
            if props is not None and hasattr(props, "inputs"):
                col.prop(getattr(props.inputs, item.identifier), "value", text=item.name)
            else:
                col.prop(mod, f'["{item.identifier}"]', text=item.name)


class MIAUYOGURT_PT_result(bpy.types.Panel):
    bl_label = "Mallado"
    bl_space_type = "VIEW_3D"
    bl_region_type = "UI"
    bl_category = "MiauYogurt"
    bl_parent_id = "MIAUYOGURT_PT_main"

    def draw(self, context):
        lay = self.layout
        s = settings(context.scene)
        lay.prop(s, "show_cache", expand=True)
        col = lay.column(align=True)
        col.label(text="En la vista 3D (el render usa siempre la malla final):")
        col.prop(s, "view_mode", text="")
        if s.view_mode == "FAST":
            col.prop(s, "fast_factor")
        lay.prop(s, "mesh_method", expand=True)
        obj = s.result
        if obj is None:
            lay.label(text="Se crea al simular")
            return
        mod = result_modifier(obj)
        if mod is None:
            lay.operator("miauyogurt.reset_mesher", text="Actualizar mallado", icon="FILE_REFRESH")
            return
        r = lay.row(align=True)
        r.prop(mod, "show_viewport", text="Malla en vista")
        r.prop(mod, "show_render", text="Malla en render")
        if s.mesh_method in SOLVER_MESHES:
            col = lay.column(align=True)
            keys = (("splash_smoothing", "splash_cube", "splash_iso", "splash_iters", "splash_weights")
                    if s.mesh_method == "SPLASH" else
                    ("surf_radius", "surf_detail", "surf_aniso", "surf_stretch", "surf_smooth_pos",
                     "surf_thickness", "surf_iters"))
            keys = keys + ("surf_temporal", "drop_cut", "drop_split")
            if s.mesh_method == "SPLASH" and not getattr(core, "HAS_SPLASH", False):
                col.label(text="Este módulo se compiló sin splashsurf", icon="ERROR")
            for k in keys:
                col.prop(s, k)
            r = lay.row(align=True)
            r.operator("miauyogurt.build_meshes", icon="MESH_ICOSPHERE")
            r.prop(s, "mesh_on_bake", toggle=True)
            # el material sigue en el modificador
            draw_mod_inputs(lay.column(align=True), mod, {"Vista rápida", "Vista de puntos", "Factor rápido", "Radio",
                                                         "Tamaño de vóxel", "Cierre", "Suavizado", "Relajar malla",
                                                  "Fundir color"})
        else:
            draw_mod_inputs(lay.column(align=True), mod, {"Vista rápida", "Vista de puntos", "Factor rápido"})
        lay.operator("miauyogurt.use_material", icon="MATERIAL")
        fmod = group_modifier(s.foam_result, GN_FOAM)
        if fmod is not None:
            box = lay.box()
            box.label(text="Espuma", icon="MOD_OCEAN")
            draw_mod_inputs(box.column(align=True), fmod)
        lay.operator("miauyogurt.reset_mesher", icon="FILE_REFRESH")
        col = lay.box().column(align=True)
        col.label(text="Atributos para tus nodos y materiales:", icon="INFO")
        col.label(text=f"fluido: velocity, {A_COLOR}, {A_MIX}, id")
        col.label(text=f"espuma: velocity, {A_KIND}, {A_LIFE}")


# --------------------------------------------------------------------------
# Actualizaciones
# --------------------------------------------------------------------------

# state: IDLE, WORK (buscando o bajando), READY (bajada, falta ponerla), DONE (falta reiniciar)
UPD = {"state": "IDLE", "msg": "", "progress": 0.0, "version": "", "names": (), "stop": False}


def _update_work(blender):
    """En otro hilo: busca, baja, comprueba y deja los archivos listos junto a los actuales."""
    try:
        plat = updater.platform_id()
        ver, size, sha, url = updater.check(plat)
        have = updater.installed_version(FOLDER)
        if not updater.is_newer(ver, have):
            UPD.update(state="IDLE", msg=f"Ya tienes la última versión ({have})")
            return
        UPD.update(version=ver, msg=f"Bajando la {ver}")
        data = updater.download(url, size, lambda p: UPD.update(progress=p), lambda: UPD["stop"])
        files = updater.unpack(data, size, sha, ver, plat, blender)
        UPD["msg"] = f"Comprobando la {ver}"
        updater.prepare(FOLDER, files, ver, plat)
        UPD.update(names=tuple(files), state="READY")
    except updater.UpdateError as e:
        UPD.update(state="IDLE", msg=str(e))
    except Exception as e:
        print("MiauYogurt: error al actualizar:", repr(e))
        UPD.update(state="IDLE", msg=f"No se pudo actualizar: {e}")


def start_update():
    if UPD["state"] != "IDLE":
        return
    UPD.update(state="WORK", msg="Buscando actualizaciones", progress=0.0, stop=False)
    threading.Thread(target=_update_work, args=(tuple(bpy.app.version),), daemon=True).start()
    if not bpy.app.timers.is_registered(_update_tick):
        bpy.app.timers.register(_update_tick, first_interval=0.3)


def _update_tick():
    """En el hilo de Blender: enseña el avance y pone los archivos cuando no hay nada en marcha."""
    redraw("VIEW_3D", "PREFERENCES")
    st = UPD["state"]
    if st == "WORK":
        return 0.3
    if st == "READY":
        if _BUSY or rendering():
            UPD["msg"] = f"La {UPD['version']} se instala al terminar lo que está en marcha"
            return 2.0
        try:
            updater.swap(FOLDER, UPD["names"])
            UPD.update(state="DONE", msg=f"Se instaló la {UPD['version']}. Cierra y vuelve a abrir Blender")
        except updater.UpdateError as e:
            UPD.update(state="IDLE", msg=str(e))
        print("MiauYogurt:", UPD["msg"])
    redraw("VIEW_3D", "PREFERENCES")
    return None


def _auto_update():
    """Una vez por sesión, al abrir Blender."""
    ad = bpy.context.preferences.addons.get(__package__)
    if bpy.app.online_access and (ad is None or ad.preferences is None or ad.preferences.auto_update):
        start_update()


class MIAUYOGURT_OT_update(bpy.types.Operator):
    bl_idname = "miauyogurt.update"
    bl_label = "Buscar actualizaciones"
    bl_description = "Busca una versión nueva en GitHub y, si la hay, la instala"

    @classmethod
    def poll(cls, context):
        return UPD["state"] == "IDLE"

    def execute(self, context):
        if not bpy.app.online_access:
            UPD["msg"] = "Blender no tiene permiso de usar internet"
            self.report({"ERROR"}, "Activa Preferencias → Sistema → Red → Permitir acceso en línea")
            return {"CANCELLED"}
        start_update()
        return {"FINISHED"}


def draw_update(lay):
    lay.operator("miauyogurt.update", icon="FILE_REFRESH")
    if UPD["msg"]:
        if UPD["state"] == "WORK" and UPD["progress"] > 0.0:
            lay.progress(factor=UPD["progress"], text=UPD["msg"])
        else:
            box = lay.box().column(align=True)
            for line in textwrap.wrap(UPD["msg"], 42):
                box.label(text=line)


class MIAUYOGURT_AP_prefs(bpy.types.AddonPreferences):
    bl_idname = __package__

    auto_update: BoolProperty(name="Actualizar solo", default=True,
                              description="Al abrir Blender busca una versión nueva y la instala; se usa desde el "
                                          "siguiente arranque. Necesita 'Permitir acceso en línea'")

    def draw(self, context):
        self.layout.label(text=f"Versión {VERSION}")
        self.layout.prop(self, "auto_update")
        draw_update(self.layout)


class MIAUYOGURT_PT_update(bpy.types.Panel):
    bl_label = "Actualizaciones"
    bl_space_type = "VIEW_3D"
    bl_region_type = "UI"
    bl_category = "MiauYogurt"
    bl_parent_id = "MIAUYOGURT_PT_main"
    bl_order = 100
    bl_options = {"DEFAULT_CLOSED"}

    def draw(self, context):
        lay = self.layout
        lay.label(text=f"Versión {VERSION}")
        ad = context.preferences.addons.get(__package__)
        if ad is not None and ad.preferences is not None:
            lay.prop(ad.preferences, "auto_update")
        if not bpy.app.online_access:
            box = lay.box().column(align=True)
            box.label(text="Blender está sin internet. Actívalo en", icon="INTERNET_OFFLINE")
            box.label(text="Preferencias → Sistema → Red")
        draw_update(lay)


HANDLERS = (
    (bpy.app.handlers.frame_change_pre, on_frame_pre),
    (bpy.app.handlers.render_init, on_render_init),
    (bpy.app.handlers.render_complete, on_render_done),
    (bpy.app.handlers.render_cancel, on_render_done),
)

classes = (
    MIAUYOGURT_Settings, MIAUYOGURT_ObjectSettings,
    MIAUYOGURT_OT_set_role, MIAUYOGURT_OT_add_field, MIAUYOGURT_OT_bake, MIAUYOGURT_OT_free,
    MIAUYOGURT_OT_reset_mesher, MIAUYOGURT_OT_use_material, MIAUYOGURT_OT_build_meshes,
    MIAUYOGURT_PT_main, MIAUYOGURT_PT_material, MIAUYOGURT_PT_advanced, MIAUYOGURT_PT_water,
    MIAUYOGURT_PT_fields, MIAUYOGURT_PT_bake, MIAUYOGURT_PT_result,
    MIAUYOGURT_AP_prefs, MIAUYOGURT_OT_update, MIAUYOGURT_PT_update,
)


def _first_load():
    on_load()


def register():
    for c in classes:
        bpy.utils.register_class(c)
    bpy.types.Scene.miauyogurt = PointerProperty(type=MIAUYOGURT_Settings)
    bpy.types.Object.miauyogurt = PointerProperty(type=MIAUYOGURT_ObjectSettings)
    if on_frame_change not in bpy.app.handlers.frame_change_post:
        bpy.app.handlers.frame_change_post.append(on_frame_change)
    if on_load not in bpy.app.handlers.load_post:
        bpy.app.handlers.load_post.append(on_load)
    for lst, fn in HANDLERS:
        if fn not in lst:
            lst.append(fn)
    # archivo ya abierto al activar o actualizar el addon
    bpy.app.timers.register(_first_load, first_interval=0.5)
    updater.clean(FOLDER)
    if not bpy.app.background:
        bpy.app.timers.register(_auto_update, first_interval=4.0)


def unregister():
    if on_frame_change in bpy.app.handlers.frame_change_post:
        bpy.app.handlers.frame_change_post.remove(on_frame_change)
    if on_load in bpy.app.handlers.load_post:
        bpy.app.handlers.load_post.remove(on_load)
    for lst, fn in HANDLERS:
        if fn in lst:
            lst.remove(fn)
    global _BUSY
    for fn in (_first_load, _auto_update, _update_tick):
        if bpy.app.timers.is_registered(fn):
            bpy.app.timers.unregister(fn)
    UPD["stop"] = True
    if core is not None:
        core.request_cancel(True)  # si quedaba un horneado en marcha, que termine
    _BUSY = None
    del bpy.types.Object.miauyogurt
    del bpy.types.Scene.miauyogurt
    for c in reversed(classes):
        bpy.utils.unregister_class(c)
