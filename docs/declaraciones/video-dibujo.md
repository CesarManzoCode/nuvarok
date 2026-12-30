---
id: video-dibujo
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/amdgpu/src/gfx/v9/dibujo
depende_de: [controlador, ctl-video-amdgpu, video-gpu, video-motores]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-045, D-052, D-066]
errores: [E-205, E-206, E-465]
zonas_protegidas:
  - ruta: usuario/controladores/video/amdgpu/src/gfx/v9/dibujo/revisor.rs#revisar
    huella: ""
    motivo: "Listas de paquetes y registros que un cliente puede mandar. Todo lo que no está se rechaza. Agregar uno que escriba registros, llame a otro IB, espere sin fin, toque la GDS o encienda el modo privilegiado de un sombreador le da a un programa la gráfica entera."
  - ruta: usuario/controladores/video/amdgpu/src/gfx/v9/dibujo/trabajos.rs#ordenar
    huella: ""
    motivo: "Las órdenes se revisan y se copian a memoria que el cliente solo puede leer. Si se mandara la memoria del cliente, podría cambiarla después de la revisión."
  - ruta: usuario/controladores/video/amdgpu/src/gfx/v9/dibujo/trabajos.rs#tropezar
    huella: ""
    motivo: "Decide quién paga un cuelgue. Un trabajo se condena al segundo tropiezo o si su espacio dio un fallo de memoria; condenar al primero castigaría a quien esperaba detrás de otro."
  - ruta: usuario/controladores/video/amdgpu/src/gfx/v9/dibujo/estado.rs#limpiar_graficos
    huella: ""
    motivo: "Estado completo de la tubería. Un registro que falte hereda lo que dejó otro cliente, y algunos valores incoherentes (etapas, grupos de primitivas, entradas de píxel) cuelgan el motor."
  - ruta: usuario/controladores/video/amdgpu/src/gfx/v9/dibujo/sombreadores.rs#VERTICES
    huella: ""
    motivo: "Código de máquina junto a su fuente: se cambian los dos a la vez, ensamblando de nuevo con llvm-mc para gfx90c."
---

# video-dibujo

Triángulos con sombreadores y trabajos de clientes dentro del servicio
[video](video.md), encima de los anillos y espacios de [video-gpu](video-gpu.md).
Vive en modo usuario ([D-021](../decisiones/D-021.md),
[D-031](../decisiones/D-031.md)), en Rust y sin código de Linux
([D-011](../decisiones/D-011.md), [D-029](../decisiones/D-029.md)).
Investigación: [I-054](../investigacion/externa/I-054.md) y, para RDNA, [I-123](../investigacion/externa/I-123.md).

## Qué hace y qué promete

- **Cuadros** (`cuadro`): un `Cuadro` es un destino lineal de 32 bits, una
  profundidad opcional, con qué se limpian y una lista de `Llamada`. Cada llamada
  dibuja triángulos indexados (16 o 32 bits) con matriz, color, ventana, recorte,
  descarte de caras, prueba de profundidad y mezcla (ninguna, premultiplicada,
  recta, suma). Las texturas son lineales, con filtro bilineal o de vecino. Las
  posiciones van de -1 a 1 con `y` hacia abajo y `z` de 0 a 1.
- **Estado entero en cada trabajo** (`estado`): ninguno depende de lo que dejó el
  anterior.
- **Sombreadores** (`sombreadores`): incluidos (vértices, color, textura, textura
  con alfa) y propios de un cliente: `Programa` describe el código y `Recurso`, lo
  que va en la tabla del dibujo desde el byte `0x100`. `s[0:1]` trae siempre la
  dirección de esa tabla.
- **Clientes** (`trabajos`): `Dibujo::abrir` da un espacio vacío; `mapear` pone
  memoria en él entre `INICIO_CLIENTE` y `FIN_CLIENTE`; `dibujar_cliente` manda un
  cuadro y `ordenar`, órdenes en crudo de gráficos, cómputo o copias. Todo corre en
  el VMID del cliente. `estado` consulta, `esperar` espera y `cerrar` suelta.
- **Revisión** (`revisor`): lo que no está en las listas se rechaza antes de
  llegar al anillo, con la palabra, el paquete y la causa.
- **Fallos**: el acceso a memoria ajena no la cambia y deja al cliente perdido, con
  un informe que trae trabajo, motor, VMID, órdenes, dirección y permiso
  ([D-035](../decisiones/D-035.md)). Un trabajo que no termina en 2 s hace que se
  recupere el motor y se vuelva a mandar todo lo pendiente; si tropieza otra vez,
  se pierde su cliente y los demás siguen. Un trabajo ajeno puede por eso correr
  dos veces.
- **Motor que no vuelve**: sus trabajos fallan con la causa, no se culpa a los
  clientes, y la memoria de los que se cierren se retiene hasta
  `motores_repuestos`.
- El servicio no acepta sombreadores propios en su espacio, porque ese espacio
  alcanza toda la memoria de la gráfica.
- **Lo que pide al motor** está en el rasgo `Grafica`, que cumple `motor::motores::Motores`: anillos, espacios, los fallos de memoria
  de un VMID, recuperar un motor y `forma`.
- **Qué gráficas:** de Vega a RDNA 4. `Forma` dice qué depende del chip: en GFX9, motores de sombreado y tuberías (en Renoir y Cezanne
  da las mismas palabras de siempre); en RDNA, `Forma::rdna`. Lo de fuera de Renoir está escrito el 2026-12-27 y el 2026-12-28, sin
  compilar ni probar.

- **Cuánto cabe:** cada trabajo de un cliente, 96 KiB de órdenes y 128 KiB de tablas, y hasta 4 trabajos en curso; lo pide el
  [escritorio](escritorio.md), que dibuja con sombreadores propios (2026-12-30, sin probar en la máquina real).

### RDNA (`rdna/`)
El cuadro, las tablas y los trabajos son los mismos. `estado`, `recursos`, `sombreadores` y `revisor` preguntan por `Forma::rdna` y, si
está, siguen por aquí:
- `tablas`: por generación, el estado limpio, dónde está cada registro y qué puede escribir un cliente. Sale de un guion.
- `estado`, `recursos`: los registros de cada dibujo y los descriptores.
- `programas`: los incluidos y los de las pruebas, ensamblados para RDNA 1, 2, 3 y 4.
- `Medidas` (motores de sombreado, salidas de color, tuberías y CU del arreglo que menos tiene) las lee `motor::gfx::medidas` al
  repartirse el motor. Sin la tabla de unidades del chip no hay dibujo, y se dice.
- **Anillos:** desde RDNA 3 los atributos de los vértices pasan por memoria, y en RDNA 4 también las posiciones y las primitivas. Cada
  cliente y el servicio tienen los suyos (de 0,75 a 10,5 MiB); el cliente los ve en `LUGAR_ANILLOS`.

Contrato de los sombreadores propios en RDNA, además de la tabla en `s[0:1]`:
- **Vértices:** geometría nueva (NGG) de paso directo en ondas de 32, hasta 32 vértices por onda. La tabla llega en `s[8:9]`, los datos del grupo en `s2` y `s3`,
  el desplazamiento del anillo de atributos en `s5` (RDNA 3 y 4) y el número de vértice en `v5` (`v3` en RDNA 4). En RDNA 1 y 2 pide su
  sitio con `GS_ALLOC_REQ`; en RDNA 3 y 4 no. Desde RDNA 3 los atributos se escriben por el descriptor de `0x10` de la tabla.
- **Píxeles:** ondas de 64, con la máscara de primitiva en `s2`. **Cómputo:** de 64, o de 32 si lo pide el despacho.
- En RDNA 1 una textura tiene que llevar el paso que sale de su ancho redondeado a 64 píxeles.

## Se toca libremente

- Agregar mezclas, comparaciones o sombreadores incluidos.
- Los límites: ranuras por cliente, resultados recordados, tiempo de espera.
- El texto de `informe` y las pruebas.

## No tocar sin revisar

- Las zonas protegidas de arriba.
- El orden de los campos de `Cliente`: el espacio se suelta antes que la memoria
  que tiene mapeada.
- La disposición de la tabla del dibujo (`TABLA_*`): la leen los sombreadores.

## Dónde tener más cuidado

- **La valla no dice si hubo fallo de memoria**: el acceso va a una página de
  descarte y el trabajo sigue ([E-206](../errores/E-206.md)). Por eso al terminar se pregunta `fallos_de`, que incluye lo que el
  aparato ya registró y nadie atendió. El fallo puede quedar anotado un poco después
  de la valla: entonces ese trabajo sale terminado y se condena al cliente en el
  siguiente.
- **Las órdenes se mapean con lectura y ejecución**: el procesador de órdenes pide
  las dos ([E-205](../errores/E-205.md)).
- **Una valla perdida cuenta como terminada**; solo `Anillo::esperar` distingue.
- **Lo que otras partes mandan directo al anillo** no está en esta cola: tras una
  recuperación, cada una vuelve a mandar lo suyo.
- La GDS, la GWS y la OA tienen que estar en cero para todos los VMID de cliente:
  el código de los sombreadores no se revisa.
- La profundidad no puede ser lineal: va en casillas de 64 KiB alineadas a 64 KiB.
- El destino y las texturas llevan un paso múltiplo de 256 bytes.

### Lo que falta
- En RDNA 4 con el procesador de órdenes de versión 2680 o posterior Mesa pone además el plazo del resumen de profundidad: no se pone.
- En RDNA, cachés de compresión de color (DCC) y de profundidad (HTILE): apagadas, como en GFX9.

## Pruebas

`dibujo::probar` corre en la gráfica y devuelve una línea por prueba: triángulo con
regla de bordes y recorte, color interpolado, textura bilineal, textura con alfa,
las cuatro mezclas, profundidad dentro de un cuadro y entre cuadros, 14 órdenes
privilegiadas rechazadas (en RDNA con sus listas), un cliente que dibuja con sus sombreadores, uno de
cómputo (en los dos anillos), uno de copias, y uno que toca memoria ajena: falla con
su informe, la memoria queda intacta y su vecino sigue. Ninguna cuelga un motor a
propósito: la recuperación de un cuelgue no tiene prueba.

Escritas el 2026-12-21; todavía no han corrido en la máquina real.
