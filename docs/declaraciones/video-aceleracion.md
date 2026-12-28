---
id: video-aceleracion
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/amdgpu/src/gfx/v9/aceleracion
depende_de: [biblioteca, ctl-video-amdgpu, video-gpu]
decisiones: [D-011, D-017, D-029, D-035, D-045]
errores: []
zonas_protegidas:
  - ruta: usuario/controladores/video/amdgpu/src/gfx/v9/aceleracion/sombreadores.rs#Sombreador
    huella: ""
    motivo: "Palabras de máquina de GCN 5 y la disposición de sus datos de usuario. Una palabra o un registro cambiado no falla al compilar: cuelga el motor de cómputo o escribe otra cosa."
  - ruta: usuario/controladores/video/amdgpu/src/gfx/v9/aceleracion/cpu.rs#componer
    huella: ""
    motivo: "Hace las mismas cuentas enteras que los sombreadores. Si cambia un redondeo aquí y no allá (o al revés), los dos caminos dejan de dar los mismos píxeles."
  - ruta: usuario/controladores/video/amdgpu/src/gfx/v9/aceleracion/mod.rs#lote
    huella: ""
    motivo: "El orden entre lotes: se espera antes de cambiar de motor o de pasar al procesador, y antes de cambiar el búfer intermedio. Quitarlo deja que un lote lea lo que otro aún no escribió."
---

# video-aceleracion

Copias, rellenos y composición 2D del manejador de video (`usuario/video`,
módulo `aceleracion`). Usa los anillos de la gráfica (copias y cómputo) a través
de la interfaz común; no toca registros. Lo aprendido del hardware está en
[I-053](../investigacion/externa/I-053.md).

## Qué hace y qué promete

**Lo que se le pide.** Lotes de operaciones sobre imágenes lineales de 32 bits
(XRGB8888, ARGB8888 premultiplicado, XRGB2101010) y NV12:
- llenar un rectángulo;
- copiar, también de una imagen sobre sí misma, convirtiendo si el formato
  difiere;
- componer: escalar (vecino o bilineal), girar (90, 180, 270) y reflejar,
  cambiar de formato, aplicar un alfa global y mezclar sobre el destino;
- convertir NV12 (BT.601 o BT.709, rango limitado o completo) a RGB, con escala
  y giro.

Hay un atajo por operación (`llenar`, `copiar`, `mezclar`, `escalar`,
`convertir`, `rotar`, `nv12`) y `lote` para varias en una sola valla. Cada lote
devuelve una `Valla` propia de la pieza; `esperar`, `terminada` y
`esperar_todo` la siguen aunque el lote haya ido por varios IB o motores.

**Límites.** Una `Imagen` o una `Nv12` solo se construye si cabe entera en su
búfer (lados de 1 a 16384, paso múltiplo de 256 y de hasta 65536 bytes). El
destino se recorta a la imagen (y a `recortada`) sin cambiar la escala; la zona
de origen de una composición debe estar entera dentro del origen, si no es un
error. A la gráfica solo llegan direcciones de ventanas ya comprobadas, y cada
descriptor de búfer lleva su largo, así que lo que se saliera lo descarta el
propio aparato. Si el destino pisa el origen, el origen se copia antes a un
búfer intermedio en memoria de video (con NV12 es un error).

**Qué motor.** En `Automatica`: hasta 8 KiB de destino sin leer memoria de video,
el procesador; solo copias y rellenos, el motor de copias (los rellenos por
líneas de más de 256 filas, cómputo); lo demás, cómputo (anillo de cómputo o,
si no lo hay, el de gráficos). Sin el motor que haga falta, el procesador. Las
otras preferencias fuerzan un camino y, si no puede, es un error.

**Mismos píxeles.** El camino por procesador hace las mismas cuentas enteras que
los sombreadores: coordenadas en 16.16 tomando centros de píxel, pesos
bilineales de 8 bits, filtrado en la profundidad del origen y paso después a la
del destino, `x/255` como `(t + (t>>8) + (t>>16)) >> 8` con `t = x + 128`,
matrices YUV en Q16. El byte sin uso de XRGB8888 se escribe en `0xff` al
componer (una copia del mismo formato lo conserva).

**Quien pide** mantiene vivos sus búferes hasta que la valla termine, y llama a
`reanudar` después de una suspensión de la gráfica.

**Fallos.** Sin memoria, sin anillo, o una valla vencida: el error del anillo
con el lote, el motor y la última tarea que el motor marcó como cumplida
([D-035](../decisiones/D-035.md)).

**Interfaz con las otras partes.** `Aceleracion::nueva(gpu, memoria)`, donde
`gpu` implementa `aceleracion::Anillos` (`anillo(Motor) -> Option<&dyn Anillo>` y `generacion()`, que elige los sombreadores
y los paquetes; `None` es Renoir o Cezanne);
cada operación recibe `Equipo { anillos, memoria }`. `probar(gpu, memoria)` es
lo que corre el servicio con `PROBAR`.

## Se toca libremente
La elección del motor y sus umbrales, los tamaños de los IB y su rotación, los
atajos, las pruebas.

## No tocar sin revisar
- `sombreadores.rs`: se genera ensamblando con `llvm-mc -arch=amdgcn
  -mcpu=gfx90c` y desensamblando con `llvm-objdump -d`; la construcción de la
  imagen no ensambla nada. Al cambiar un sombreador se cambian las palabras, los
  registros que usa y, en `pm4.rs`, sus datos de usuario.
- `sombreadores_rdna.rs` (RDNA 1 y 2), `sombreadores_rdna3.rs` y `sombreadores_rdna4.rs`: las mismas cuentas y los mismos datos de
  usuario que los de GCN 5, en ondas de 64, con su fuente comentada. Los datos de [I-123](../investigacion/externa/I-123.md).
  Escritos el 2026-12-27, sin compilar ni probar.
- `cpu.rs`: cambia a la vez que los sombreadores, los cuatro juegos.
- `mod.rs#lote`: el orden entre motores.

## Dónde tener más cuidado
- El motor de copias no ve las cachés de cómputo: cada IB de cómputo empieza y
  cada despacho termina escribiendo e invalidando L2, L1 y la caché de
  constantes, y al cambiar de motor se espera con el procesador.
- Los descriptores van en los registros de usuario (16 como máximo): por eso las
  banderas y los pasos viajan empaquetados.
- `memoria.vaciar_hdp()` se llama antes de cada envío y antes de leer con el
  procesador lo que escribió la gráfica: tiene que valer para los dos sentidos.

## Pruebas
`probar` (a pedido del servicio):
- valores calculados a mano por el procesador (mezcla, bilineal, NV12);
- límites: imágenes y zonas que no caben se rechazan; lo recortado del todo no
  escribe;
- cada operación por la gráfica contra la misma por el procesador, comparando el
  búfer entero: llenar y copiar (también sobre sí misma) por copias y por
  cómputo; mezclar premultiplicado y con alfa global; ampliar y reducir vecino y
  bilineal; convertir a 2101010 y desde 2101010; girar y reflejar; NV12 con las
  cuatro matrices; y un lote mezclado en una sola valla;
- velocidad en MiB/s a 1920×1080 por copias, por cómputo y por procesador (este
  en memoria de sistema).
