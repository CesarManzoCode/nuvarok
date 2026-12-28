---
id: video-motores
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/amdgpu/src/motor/
depende_de: [ctl-video-amdgpu, video-gpu]
decisiones: [D-011, D-017, D-021, D-029, D-035]
errores: [E-411]
zonas_protegidas: []
---

# video-motores

Los motores de gráficos, cómputo y copias de las AMD que no son Renoir, Lucienne, Barceló ni Cezanne:
de Vega 10 a Navi 48. Los de esas cuatro siguen siendo los de [video-gpu](video-gpu.md). Parte de
[ctl-video-amdgpu](ctl-video-amdgpu.md). Investigación: [I-123](../investigacion/externa/I-123.md).

**Escrito entre el 2026-12-26 y el 2026-12-28, sin compilar ni probar en ninguna máquina.**

## Qué hace y qué promete

### Cómo se reparte
Una pieza por bloque con tablas por generación; ninguna copia por chip.

| Archivo | Qué es |
|---|---|
| `perfil` | qué chip es: generación (`Gen`: G9, G10, G103, G11, G12), versión de cada bloque y cuántas unidades trae |
| `tablas`, `acceso` | dónde está cada registro del bloque gráfico y del SDMA en las cinco generaciones |
| `hubs` | GFXHUB y MMHUB: aperturas, contextos, vaciado de la TLB y fallos |
| `nbio` | puente del bus: reparto de campanas y avisos |
| `psp`, `microcodigo` | PSP 3.1 a 14: su propio sistema, anillo, TMR y carga; qué archivos lleva cada chip |
| `energia` | negar y permitir GFXOFF, encendido por la IMU y modo 2 |
| `gfx`, `dorados`, `limpio` | RLC, CP (F32 y RS64), valores dorados y estado limpio |
| `colas`, `mes` | descriptores de cola (MQD/HQD) y el planificador de RDNA 3 y 4 |
| `sdma`, `paquetes` | motor de copias 4 a 7 y los paquetes que cambian de RDNA en adelante |
| `tarjeta` | encender una tarjeta que nadie encendió o que se quedó sin corriente, y reiniciarla entera |
| `generacion` | `General`: contesta lo que las piezas compartidas preguntan (`gpu::generacion::Generacion`) |
| `conjunto`, `motores` | `Conjunto`, los motores en marcha; `Motores`, estos o los de Renoir con los mismos pedidos |

La GART, los espacios de clientes, los anillos, los sucesos y el IH son los de [video-gpu](video-gpu.md): preguntan a
`Generacion` lo que cambia, y con `Renoir` hacen lo de siempre.

### Arranque
`Conjunto::avanzar` hace una parte cada vez, y ninguna espera más que a un motor; `Conjunto::arrancar`, todas seguidas. Cada etapa dice
de cuáles depende y guarda su resultado. Van en este orden: interrupciones, energía (en las integradas), PSP, microcódigo, ASD, energía (en las tarjetas, cuya SMU recibe entonces su microcódigo), reparto, GFXHUB, RLC,
MES (RDNA 3 y 4), cómputo, gráficos y copias. Un motor que no arranca deja su anillo en `None` y su trabajo va por el procesador.
- **GCN 5:** el PSP pone cada pieza en su procesador. **RDNA:** las deja en su memoria y el RLC las reparte solo.
- **Phoenix, Hawk Point, Strix y Krackan:** la IMU enciende el motor por orden de la SMU.
- El GFXHUB no se programa en RDNA 3 y 4 hasta terminado el reparto: antes no contesta.

### Cuándo arrancan
Sin detener al servicio: un hilo espera a que se abra el paquete del microcódigo, lo lee y avisa; con ese aviso el servicio hace una
parte del arranque y pide la siguiente (`AVISO_PASO`), y entre una y otra atiende lo demás. Al quedar en marcha se emite `Recuperado`,
y con él cambian las capacidades. Se intenta una sola vez: un fallo queda en el informe. Si la máquina se duerme a medias, al
despertar empieza otra vez con lo ya leído.

### Tarjetas que nadie encendió
La segunda tarjeta de la máquina puede llegar sin iniciar: lo dice el marcador 7 del BIOS o la memoria sin tamaño. Se corre la orden de
encendido de su BIOS antes de leer nada más.

### Microcódigo
`microcodigo::archivos` dice qué archivos necesita cada chip y cuáles son opcionales; los patrones están en `main.rs`. Entran 332
archivos y 13,8 MB comprimidos en total; 1,1 MB son los de Renoir y Cezanne, que ya estaban. La carpeta entera son 743 y 32 MB. Un
chip usa entre 146 y 762 KiB. No están ahí los del video (VCN), la pantalla (DMCUB) ni las tarjetas de solo cálculo.

### Cuelgues
Un paso por llamada: matar los trabajos en los sombreadores; reiniciar el motor (CP y tuberías, o el SDMA; en RDNA 4, solo la cola o
su tubería, si el microcódigo sabe); en las integradas, modo 2 y arranque entero; retirar el motor. Cuando un motor se retira en una
tarjeta, el módulo la reinicia entera, como mucho una vez cada 10 minutos y nunca si la imagen solo la sabe encender el firmware.
- **Reinicio entero** (`tarjeta::reiniciar`, también por `ControladorVideo::reiniciar`): BACO en Vega 10 y 12 si el BIOS y el fusible
  lo permiten; modo 1 por el PSP 9 y 11; modo 1 por la SMU en 13.0.0, 13.0.7, 13.0.10, 14.0.2 y 14.0.3. El núcleo guarda y repone la
  configuración PCI alrededor (`AparatoReinicioPropio`). Después la enciende su BIOS, vuelve la pantalla y los motores arrancan por
  partes; los espacios de clientes, los códecs y las imágenes en la memoria de video se pierden.

### Copias
Donde hay dos instancias del SDMA, el servicio copia en la primera y los clientes en la segunda; si la segunda no arranca, todos van
por la primera. Se decide en el primer arranque.

### Registros que guarda el RLC
En Raven 2 y Vega 12 el manejador le escribe al RLC la lista de registros que guarda y repone (`microcodigo::lista_rlc`); en las demás
la carga el PSP o el propio RLC.

### Dormir y despertar
`suspender` saca las colas, detiene los procesadores, devuelve la TMR, cierra el PSP y permite GFXOFF en las integradas; `reanudar`
arranca todo con los mismos espacios. Una tarjeta que vuelve sin corriente se enciende antes con la orden de su BIOS. Si se perdió la
memoria de video, los motores se crean otra vez.

### Dos gráficas
`importar` pone en la GART la memoria de otra gráfica o de otro programa. Pide principio de página y paso múltiplo de 256. La pantalla
no la lee: se copia antes a un búfer de video.

## Se toca libremente
Textos, plazos y versiones nuevas en las tablas, con su fuente en I-123.

## No tocar sin revisar
- El orden de `Conjunto::arrancar` y `repartir`, y el de las piezas en `microcodigo::piezas`.
- `Psp::drop`: lo que el PSP no confirmó haber soltado no vuelve al reparto.
- `hubs::registro_base_video`: el segmento cambia entre versiones ([E-411](../errores/E-411.md)).

## Dónde tener más cuidado
- El buzón de la SMU se habla desde `energia` y desde `smu/`: siempre en el mismo hilo y esperando la respuesta anterior.
- `tablas.rs`, `dorados.rs` y `limpio.rs` salieron por guion de las cabeceras de AMD: no se retocan a mano.

### Lo que falta
- **Reinicio entero** en Vega 20 y Navi 1x por BACO (lo hace la SMU con su mensaje, y no está cotejado el ciclo entero): van por
  modo 1. En Navi 2x el modo 1 va por el PSP, no por el mensaje de la SMU. Las demás contestan «no soportado».
- La tercera y la cuarta instancia del SDMA de Navi 21 y 22 quedan detenidas.
- Sin LBPW y sin compuertas de reloj finas. Las cachés del SDMA 5.2 a 7 van con la política de siempre: solo afecta la velocidad.
- El reparto de unidades de Vega 20 no está publicado: el informe no cuenta sus unidades.
- No se le pregunta al PSP 14 cuánta memoria aparta su firmware: se dejan 64 MiB. Tampoco se hace el entrenamiento de memoria en frío.
- Un defecto de Navi 1x al vaciar la TLB mientras copia el SDMA no tiene su rodeo.
- Con `importar`, la memoria de video de otra gráfica se alcanza de igual a igual por el bus; que el puente de la máquina lo permita no se comprueba.

## Pruebas
Las de `gpu::probar` y `aceleracion::probar`, que corren igual sobre `Motores`.
