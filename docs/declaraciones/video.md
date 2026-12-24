---
id: video
tipo: declaracion
capa: pieza
codigo: usuario/video/src/lib.rs, usuario/video/src/main.rs, usuario/video/src/servicio.rs, usuario/video/src/servicio/, usuario/video/src/base/, usuario/video/src/protocolo.rs, usuario/video/src/protocolo/, usuario/video/src/cliente.rs
depende_de: [comun, biblioteca, administrador, aparatos, consola, llamadas, video-atom, video-edid, video-pantalla, video-gpu, video-aceleracion, video-dibujo, sonido]
decisiones: [D-011, D-012, D-017, D-021, D-029, D-031, D-035, D-052]
errores: [E-193, E-201, E-272, E-288]
zonas_protegidas:
  - ruta: usuario/video/src/base/memoria.rs#Vram
    huella: ""
    motivo: "Reparte la memoria de video apartando lo que usa el firmware: un tramo mal apartado pisa la imagen a la vista, la tabla de descubrimiento o la zona del procesador de seguridad."
  - ruta: usuario/video/src/servicio/salida.rs#liberar_pantalla
    huella: ""
    motivo: "El orden en que se devuelve la pantalla (hardware, PantallaCambiar, manija): otro orden deja la consola del núcleo dibujando donde no se ve."
  - ruta: usuario/video/src/servicio/arranque.rs#arrancar
    huella: ""
    motivo: "Las reservas de la memoria de video se hacen antes de la primera asignación; ninguna etapa arrastra a las que no dependen de ella."
---

# video

Manejador de video de modo usuario para la gráfica Radeon integrada
(`usuario/video`): la base, el servicio y su protocolo. La pantalla, el motor
gráfico, la aceleración, el dibujo, el BIOS, los datos del monitor y el audio
de la salida son otras partes con su propia declaración
([video-pantalla](video-pantalla.md), [video-gpu](video-gpu.md),
[video-aceleracion](video-aceleracion.md), [video-dibujo](video-dibujo.md),
[video-atom](video-atom.md), [video-edid](video-edid.md),
[sonido](sonido.md)). Investigación: [I-048](../investigacion/propia/I-048.md).

## Qué hace y qué promete

### Mensaje inicial (`lib.rs`)
`papel::CANAL` `video` (servicio) y `aparatos` (conexión con el
administrador); `papel::RECURSO` `pantalla` (`PantallaObtener`,
`PantallaCambiar`), `memoria-fisica` (la sombra del BIOS) y `energia`;
`papel::PROGRAMA` `gpu-*.bin` (microcódigo). Corre como programa propio o en el
[anfitrion](anfitrion.md) si la gráfica comparte grupo de aislamiento con otro
manejador; en la máquina de César la gráfica está sola en el suyo.

### Base (`base/`)
- `aparato`: comprueba que es de AMD, mapea BAR 0 (memoria de video visible),
  BAR 2 (campanas, sin caché) y BAR 5 (registros), dominio de DMA, bus maestro
  y MSI. No reinicia la gráfica: compartiría puente con el USB y el sonido.
- `descubrimiento`: lee la tabla del final de la memoria de video (por el BAR 0
  o por el índice MM) y la valida entera (firmas y sumas); de ella salen las
  bases y versiones de cada bloque. No hay direcciones de registros fijas salvo
  las que hacen falta para leerla.
- `registros` (`Mmio`, implementa `interfaz::Registros`): por el BAR 5 y, fuera
  de él, por el par índice/dato de NBIF. Un bloque que la tabla no trae se lee
  como todo unos y queda anotado en el informe.
- `bios`: la sombra de 0xC0000; si no valida (firma, largo, suma, tablas), la
  ROM de expansión del aparato si el firmware la dejó encendida, y el principio
  de la memoria de video. Si ninguna vale, dice por qué cada una.
- `memoria` (`Memorias`, implementa `MemoriaVideo`): memoria de video de la
  parte que se ve por el BAR 0, apartando lo del firmware (desde el principio
  hasta el fin de la imagen encendida y al menos 16 MiB), lo que el BIOS
  reserva y los últimos 16 MiB; memoria del sistema contigua si se puede,
  fijada en el dominio de DMA y puesta en la GART.

### Arranque (`servicio/arranque.rs`)
Aparato, tabla, BIOS, memoria de video, pantalla (sin apagar nada), DMA, GART,
MSI, motor gráfico (con sus etapas), aceleración (por el procesador si no hay
motor) y dibujo. Cada etapa deja «bien» o «FALLO» con su causa en el informe.
Si la salida del firmware tiene un monitor con audio y su señal lo lleva (HDMI o
DisplayPort; en la máquina de César el firmware la deja como DVI, que no), se
enciende su audio (lo
usa [sonido](sonido.md)).

### La pantalla y el núcleo
- El dueño de la pantalla es una conexión (`TOMAR`). Mientras lo es, el
  servicio tiene la manija de `PantallaObtener` y la consola no dibuja.
- Cada modo y cada superficie mostrada se le dice al núcleo con
  `PantallaCambiar`: si el núcleo cae con el video en marcha, su pantalla de
  fallo sale en la imagen que se ve (D-035).
- Al fijar un modo, si la superficie tiene algo que mostrar y sale todo negro, la
  salida se enciende de nuevo; si sigue negra, `FIJAR_MODO` falla con la causa y los
  registros ([E-272](../errores/E-272.md)). Antes de fijar o mostrar se vacía lo
  escrito por el procesador en la memoria de video.
- Al fijar un modo el monitor se lee una sola vez por I2C: el audio se enciende con
  lo ya leído (desde el 2026-12-23, sin probar en la máquina real).
- Después de soltar, con la consola ya dibujada, se comprueba que haya imagen; si
  todo sale negro, la salida se enciende de nuevo.
- Al soltar (`SOLTAR` o al cerrarse la conexión): audio apagado, cursor y
  plano fuera, `MotorPantalla::restaurar`, `PantallaCambiar(0)` y la manija.
- El audio de la salida se apaga antes de cambiar de modo o de salida y se
  enciende después; una superficie no se libera mientras la pantalla pueda
  seguir leyéndola (`cambio_pendiente`).

### Interrupciones y motores
La interrupción MSI llega al puerto del servicio: los sucesos de pantalla van
a la pantalla (el blanqueo avisa a los suscritos a vsync; otro suceso hace
mirar los conectores) y los de los motores a `dibujo`. Si el aviso de blanqueo
no llega en 200 ms, se sondea cada cuadro. Cada medio segundo se buscan motores
colgados (`Gpu::vigilar`) y conexiones de monitor. Tras recuperar un motor (lo
haga el servicio o `dibujo`), la aceleración se prepara otra vez y las vallas
entregadas antes se contestan como perdidas en vez de darlas por hechas.

### Protocolo (`protocolo.rs`)
Conectores, EDID, modos, estado, dueño, modo, superficies en memoria de video o
del sistema (la conexión recibe una rebanada de la memoria), mostrar en vsync,
segundo plano, cursor, gama, vsync, apagar, eventos (conexión, vsync,
recuperado), las cinco operaciones 2D con sus vallas, los trabajos de clientes
(búferes, abrir y cerrar el espacio propio, mapear, órdenes en crudo, cuadros
`cuadro_red`, estado y espera), audio de la salida,
comprobaciones de cada parte, energía y conectar. `cliente.rs` es su cliente.
Lo que una conexión crea se suelta al cerrarse.

### Energía
Al dormir termina lo pendiente, apaga el audio, suspende el motor, deja un
testigo en la memoria de video y guarda la tabla de la GART. Al volver:
- si el testigo sigue (S3 o suspensión cancelada), el motor se reanuda;
- si no (hibernación), se repone la tabla de la GART, se vuelve a leer la
  pantalla y el motor y el dibujo se crean de nuevo: los espacios de los
  clientes y lo que había en la memoria de video se pierden.
En los dos casos se vuelve a programar el modo fijado (o el del firmware) y se
avisa `RECUPERADO` (`a` = 1 si se perdió la memoria de video).

Los avisos de un suscriptor lento se guardan en su buzón y salen cuando hay lugar, menos el vsync, que lo repone el siguiente. ([E-288](../errores/E-288.md); 2026-12-23, escrito, sin probar en la máquina real).

## Se toca libremente
Textos del informe, operaciones nuevas del protocolo y plazos.

## No tocar sin revisar
- `base/memoria.rs#Vram`, `servicio/salida.rs#liberar_pantalla` y
  `servicio/arranque.rs#arrancar`: ver las zonas protegidas.

## Dónde tener más cuidado
- **Si el núcleo cae, lo que está encima de la imagen queda encima:** el cursor,
  el segundo plano y una salida apagada con `APAGAR` no los quita el núcleo,
  que solo sabe dónde está la imagen principal.
- **Una rebanada de memoria no se puede quitar.** Quien destruye una superficie
  y la sigue mapeada puede ver lo que después se reparta en ese tramo.
- **Volver a lanzar el manejador** sin reiniciar la máquina no está garantizado:
  la gráfica no tiene reinicio de función, y el de bus arrastraría al USB.
- El servicio atiende en un solo hilo: nada de lo que hace por su cuenta puede tardar más que
  la paciencia de un cliente ([E-201](../errores/E-201.md)).
- Los errores de las partes llegan al cliente completos; una causa de más de
  12 KiB solo queda entera en el informe.

## Pruebas
La sección «video» de [inicio](inicio.md) ejercita el servicio por su canal y
pide a cada parte sus comprobaciones (`PROBAR`): informe sin fallos, energía,
conectores, EDID y modos, modo actual, patrón propio, cursor, plano, 1280×720 y
vuelta, cambio en vsync con su período, gama, operaciones 2D con píxeles
leídos, trabajo y triángulo de un cliente, audio, eventos y, pase lo que pase,
la consola del núcleo de vuelta.
