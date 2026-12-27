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

**Escrito el 2026-12-27, sin compilar ni probar en ninguna máquina.**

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
| `tarjeta` | encender una tarjeta que se quedó sin corriente, BACO y modo 1 |
| `generacion` | `General`: contesta lo que las piezas compartidas preguntan (`gpu::generacion::Generacion`) |
| `conjunto`, `motores` | `Conjunto`, los motores en marcha; `Motores`, estos o los de Renoir con los mismos pedidos |

La GART, los espacios de clientes, los anillos, los sucesos y el IH son los de [video-gpu](video-gpu.md): preguntan a
`Generacion` lo que cambia, y con `Renoir` hacen lo de siempre.

### Arranque
`Conjunto::iniciar` corre etapas; cada una dice de cuáles depende y guarda su resultado. Interrupciones, energía (en las
integradas), PSP, microcódigo, ASD, energía (en las tarjetas, cuya SMU recibe entonces su microcódigo), reparto, GFXHUB, RLC,
MES (RDNA 3 y 4), cómputo, gráficos y copias. Un motor que no arranca deja su anillo en `None` y su trabajo va por el procesador.
- **GCN 5:** el PSP pone cada pieza en su procesador. **RDNA:** las deja en su memoria y el RLC las reparte solo.
- **Phoenix, Hawk Point, Strix y Krackan:** la IMU enciende el motor por orden de la SMU.
- El GFXHUB no se programa en RDNA 3 y 4 hasta terminado el reparto: antes no contesta.

### Cuándo arrancan
El microcódigo está en el paquete con todos los controladores, que se abre después que la pantalla. `arranque_general` lo pide sin
esperar; si aún no se puede leer, la imagen sigue y `vigilar` lo intenta cada vez. Al quedar en marcha se emite `Recuperado`, y con
él cambian las capacidades. Se intenta una sola vez: un fallo queda en el informe.

### Microcódigo
`microcodigo::archivos` dice qué archivos necesita cada chip y cuáles son opcionales; los patrones están en `main.rs`. Entran 332
archivos y 13,8 MB comprimidos en total; 1,1 MB son los de Renoir y Cezanne, que ya estaban. La carpeta entera son 743 y 32 MB. Un
chip usa entre 146 y 762 KiB. No están ahí los del video (VCN), la pantalla (DMCUB) ni las tarjetas de solo cálculo.

### Cuelgues
Un paso por llamada: matar los trabajos en los sombreadores; reiniciar el motor (CP y tuberías, o el SDMA); en las integradas, modo 2
y arranque entero; retirar el motor. Nunca se hacen solos el modo 1 ni BACO: apagan la pantalla.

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
- **BACO** solo en Vega 10 y 12, y nada lo llama. En Vega 20, Navi y siguientes pide la tabla de energía de la SMU: contesta «no soportado».
- **Modo 1:** solo por el PSP 3.1 y 11, y sin la vuelta: el núcleo no deja reponer los BAR. En los demás PSP lo hace la SMU: contesta «no soportado».
- **RDNA 4 no reinicia solo su motor gráfico:** si matar los trabajos no basta, el motor se retira.
- **Tarjetas:** los motores trabajan con los relojes de arranque; subirlos es de `smu/`.
- **Una tarjeta sin ninguna salida encendida por el firmware no entra,** ni para dibujar. El servicio elegiría como principal una
  gráfica sin imagen antes que la del firmware; primero tiene que dejar de hacerlo.
- **Triángulos y clientes en RDNA:** no se ofrecen; van las copias, los rellenos y la composición. En GCN 5 sí se ofrecen.
- Solo trabaja la primera instancia del SDMA. Sin guardar y reponer registros (SRM) en Raven 2 y Vega 12, sin LBPW y sin compuertas
  de reloj finas. Las cachés del SDMA 5.2 a 7 van con la política de siempre: solo afecta la velocidad.
- El reparto de unidades de Vega 20 no está publicado: el informe no cuenta sus unidades.
- No se le pregunta al PSP 14 cuánta memoria aparta su firmware: se dejan 64 MiB. Tampoco se hace el entrenamiento de memoria en frío.
- Un defecto de Navi 1x al vaciar la TLB mientras copia el SDMA no tiene su rodeo.
- Con `importar`, la memoria de video de otra gráfica se alcanza de igual a igual por el bus; que el puente de la máquina lo permita no se comprueba.

## Pruebas
Las de `gpu::probar` y `aceleracion::probar`, que corren igual sobre `Motores`.
