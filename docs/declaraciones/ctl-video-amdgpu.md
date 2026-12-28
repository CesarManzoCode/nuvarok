---
id: ctl-video-amdgpu
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/amdgpu
depende_de: [biblioteca, controlador, pantalla, video, video-atom, video-pantalla, video-gpu, video-aceleracion, video-dibujo]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-045, D-052]
errores: [E-193, E-201, E-272]
zonas_protegidas:
  - ruta: usuario/controladores/video/amdgpu/src/base/memoria.rs#Vram
    huella: ""
    motivo: "Reparte la memoria de video apartando lo que usa el firmware: un tramo mal apartado pisa la imagen a la vista, la tabla de descubrimiento o la zona del procesador de seguridad."
  - ruta: usuario/controladores/video/amdgpu/src/arranque.rs#arrancar
    huella: ""
    motivo: "Las reservas de la memoria de video se hacen antes de la primera asignación; ninguna etapa arrastra a las que no dependen de ella."
---

# ctl-video-amdgpu

Módulo de las gráficas de AMD. Hoy, una: la Radeon integrada Cezanne (`1002:1638`, la de la
máquina de César). Sus partes: [video-pantalla](video-pantalla.md),
[video-gpu](video-gpu.md), [video-aceleracion](video-aceleracion.md),
[video-dibujo](video-dibujo.md), [video-atom](video-atom.md) y el audio de la salida
([sonido](sonido.md)). Investigación: [I-048](../investigacion/propia/I-048.md).

## Qué hace y qué promete

### Orden del código (`src/`)
Por bloque de hardware y versión: `dcn/v2_1` (pantalla), `gfx/v9` (gráficos, cómputo, 2D y
dibujo), `gmc/v9` (memoria), `sdma/v4` (copias), `psp/v12`, `smu/v12`, `ih/v4`. Común a
todas: `base` (aparato, tabla de descubrimiento, BIOS, memoria), la biblioteca
[video-atom](video-atom.md) y `gpu` (anillos,
paquetes, sucesos). `arranque` los pone en marcha y `controlador_video` los presenta como
`ControladorVideo`.

**Otra AMD** agrega la carpeta de cada versión nueva junto a la que hay (`dcn/v3_0`,
`gfx/v10`…), su regla y su firmware en `main.rs`, y en `arranque` elige por lo que diga la
tabla de descubrimiento. No se cambia una versión que ya anda para que sirva a otra.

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

### Arranque (`arranque.rs`)
Aparato, tabla, BIOS, memoria de video, pantalla (sin apagar nada), DMA, GART,
MSI, motor gráfico (con sus etapas), aceleración (por el procesador si no hay
motor) y dibujo. Cada etapa deja «bien» o «FALLO» con su causa en el informe.
Si la salida del firmware tiene un monitor con audio y su señal lo lleva (HDMI o
DisplayPort; en la máquina de César el firmware la deja como DVI, que no), se
enciende su audio (lo
usa [sonido](sonido.md)).

### Como controlador (`controlador_video.rs`)
- `aplicar` comprueba todo antes; si algo falla a la mitad, deshace lo hecho.
- `comprobar_imagen`: si la superficie tiene algo y sale todo negro, enciende la salida de
  nuevo; si sigue negra, falla con los registros ([E-272](../errores/E-272.md)).
- Tras recuperar un motor, la aceleración se prepara otra vez y las vallas entregadas antes
  se contestan como perdidas.
- **Dormir**: suspende el motor, deja un testigo en la memoria de video y guarda la tabla de
  la GART. Al volver, si el testigo sigue, el motor se reanuda; si no (hibernación),
  repone la tabla, lee la pantalla otra vez y crea el motor y el dibujo de nuevo.

## Se toca libremente
Textos, plazos, y agregar versiones de bloques.

## No tocar sin revisar
- `base/memoria.rs#Vram` y `arranque.rs#arrancar`: ver las zonas protegidas. Cada parte
  tiene además las suyas en su declaración.

## Dónde tener más cuidado
- La gráfica no tiene reinicio de función, y el de bus arrastraría al USB: volver a
  cargar el módulo sin reiniciar la máquina no está garantizado.
- Una rebanada de memoria no se puede quitar: quien destruye un búfer y lo sigue
  mapeado puede ver lo que después se reparta en ese tramo.

### Lo que falta
- La mudanza al módulo (2026-12-25) no se ha compilado ni probado.
- Las demás AMD: ninguna tiene regla.
- Varias pantallas a la vez, matriz de color, HDR, frecuencia variable, DSC, MST y brillo:
  `aplicar` y lo demás contestan `NoSoportado`.
- Video comprimido (VCN): `NoSoportado`.
- Mostrar memoria de otra gráfica: `NoSoportado`.
- El ISP de cámara (ISP4): `isp.rs` está escrito y sin enganchar (ver
  [ctl-camara-isp4](ctl-camara-isp4.md)).

## Pruebas
Las de cada parte, por `ControladorVideo::probar`, en la sección «video» de
[inicio](inicio.md).
