---
id: ctl-video-amdgpu
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/amdgpu
depende_de: [biblioteca, controlador, pantalla, video, video-atom, video-pantalla, video-gpu, video-motores, video-aceleracion, video-dibujo, video-flujo]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-045, D-052]
errores: [E-193, E-201, E-272, E-411, E-412]
zonas_protegidas:
  - ruta: usuario/controladores/video/amdgpu/src/base/memoria.rs#Vram
    huella: ""
    motivo: "Reparte la memoria de video apartando lo que usa el firmware: un tramo mal apartado pisa la imagen a la vista, la tabla de descubrimiento o la zona del procesador de seguridad."
  - ruta: usuario/controladores/video/amdgpu/src/arranque.rs#arrancar
    huella: ""
    motivo: "Las reservas de la memoria de video se hacen antes de la primera asignación; ninguna etapa arrastra a las que no dependen de ella."
  - ruta: usuario/controladores/video/amdgpu/src/vcn/flujo_jpeg.rs#revisar
    huella: ""
    motivo: "El motor JPEG escribe en el espacio del manejador tanto como diga la cabecera del flujo. Dejar pasar una segunda cabecera, o un tamaño sin comprobar, deja a un programa escribir fuera de su búfer."
---

# ctl-video-amdgpu

Módulo de las gráficas de AMD desde Vega hasta RDNA 4. Las integradas Renoir, Lucienne, Cezanne
(`1002:1638`, la de la máquina de César) y Barceló van enteras; las demás dan imagen en el modo que
dejó el firmware, medidas y sus motores. Sus partes: [video-pantalla](video-pantalla.md),
[video-gpu](video-gpu.md), [video-motores](video-motores.md), [video-aceleracion](video-aceleracion.md),
[video-dibujo](video-dibujo.md), [video-atom](video-atom.md) y el audio de la salida
([sonido](sonido.md)). Investigación: [I-048](../investigacion/propia/I-048.md),
[I-087](../investigacion/externa/I-087.md), [I-123](../investigacion/externa/I-123.md) e
[I-124](../investigacion/externa/I-124.md).

## Qué hace y qué promete

### Orden del código (`src/`)
Por bloque de hardware y versión: `dcn/v2_1` (pantalla), `gfx/v9` (gráficos, cómputo, 2D y
dibujo), `gmc/v9` (memoria), `sdma/v4` (copias), `psp/v12`, `smu/v12`, `ih/v4`. Común a
todas: `base` (aparato, tabla de descubrimiento, BIOS, memoria), `atom` y `gpu` (anillos,
paquetes, sucesos). `arranque` los pone en marcha y `controlador_video` los presenta como
`ControladorVideo`. `motor`: los motores de las que no van por `arranque`. `smu` es la energía de todas y
`vcn`, el video comprimido.

### Qué camino toma cada gráfica
`controlador_video::iniciar` elige por el número PCI: las cuatro de arriba van por `arranque`; toda
otra gráfica AMD, por `arranque_general`, que la reconoce por la versión de su bloque de gráficos
(`base/chips.rs`), de Vega 10 a Navi 48.
- Lo desconocido, y toda AMD anterior a Vega, se rechaza sin haber escrito nada en el aparato: sigue
  la imagen básica. También si el firmware no dejó ninguna salida encendida o no se entiende.
- **Una versión nueva** se agrega a las tablas de `motor/`, elegida por la tabla de descubrimiento. No se cambia lo que corre
  en la Cezanne para que sirva a otra.

### Las que no son Renoir ni Cezanne (`arranque_general.rs`)
- **Pantalla:** las salidas que dejó encendidas el firmware, en su modo, con cambio de superficie,
  vsync, EDID y conectores; puntero por hardware hasta 64×64 en DCN 2.0 a 4.1 si cada salida usa una
  tubería. Ver [video-pantalla](video-pantalla.md).
- **Motores:** arrancan en cuanto se puede leer su microcódigo ([video-motores](video-motores.md)). Con ellos, el 2D va por la
  gráfica; en Vega y Raven, también el dibujo. Mientras tanto, o si fallan, el 2D va por el procesador.
- **Energía:** ver «Energía».
- **Desconexión:** una tarjeta que se lee todo unos se da por `ausente`.
- **Dormir:** al volver, si la memoria de video no se conservó, se vuelve a leer la pantalla. Una
  tarjeta que perdió la energía se enciende con la orden de su BIOS y recupera sus motores, pero no la imagen: no se sabe ponerle modo.

### Energía (`smu/`)
La de Renoir y Cezanne es `v12`. Las demás entran por `energia`, que elige por la versión del
procesador de energía (MP1):
- **Integradas** (Van Gogh, Rembrandt, Raphael, Mendocino, Phoenix, Strix): la tabla de medidas
  (temperaturas, relojes, consumo), GFXOFF y el encendido del video y del JPEG, por mensajes. Raven,
  Picasso y Raven 2: su sensor, dos mensajes de reloj y el encendido del video. Lo demás lo gobierna el
  firmware de la máquina.
- **Tarjetas** (`tarjeta`, con los datos de SMU 9 a 14 en `familias`): sensor y vueltas del ventilador
  por el bloque térmico, que andan sin nada más. Con el microcódigo del procesador de energía cargado
  (lo carga el PSP al arrancar los motores): tabla de medidas, perfiles de carga, límite de consumo, topes
  de reloj, GFXOFF, encendido del video, BACO y preparar la descarga (BOCO).
- **Puesta en marcha en las tarjetas** (`encendido`, de Navi 1x a 4x), antes de tocar el motor gráfico: se
  le sube su tabla de potencia (en Navi 1x y 2x armada con lo del BIOS; en 3x, la suya con lo de la placa;
  en 4x y donde el PSP las protege, ninguna), se le dice qué puede encender, se calibra y se encienden sus
  funciones. La memoria y el reloj con que la lee la pantalla quedan en su máximo, porque la pantalla
  todavía no avisa cuándo se puede cambiar. Si falla a medias, el ventilador queda automático.
- **Un solo buzón** (`energia::buzon_de`): el de `motor/energia.rs` es el mismo.
- **Ventilador:** automático desde que el procesador de energía contesta; fijo o curva de temperatura y
  por ciento solo por orden, por el bloque térmico, quitándoselo antes. Vuelve al automático al pasar de
  95 grados, si el sensor no contesta, si tomarlo falla a medias, al dormir y al cerrar. La curva la sigue
  `atender`.

### Video comprimido (`vcn/`)
Se anuncia en `Capacidades.codecs` lo que el chip trae y el módulo puede encender. **Todo lo que no es
JPEG necesita que el PSP cargue el microcódigo** (`vcn/carga.rs#psp_cargar_video`): se hace en cuanto su
anillo está abierto y el archivo se puede leer, y otra vez si el PSP se vuelve a abrir (al despertar, tras
un reinicio). Esas normas se anuncian solo cuando la carga salió bien, también en la Cezanne.

| Motor | Chips | Decodifica | Codifica |
|---|---|---|---|
| UVD 7 y VCE 4 | Vega 10, 12 y 20 | H.264, H.265 (8 y 10 bits), hasta 4096×4096 | H.264 (VCE), H.265 de 8 bits (UVD) |
| VCN 1 | Raven, Picasso, Raven 2 | y VP9 | H.264, H.265 de 8 bits |
| VCN 2 | Navi 1x, Renoir, Cezanne | hasta 8192×4352 (H.264, 4096×4096) | H.264, H.265 (8 y 10 bits) |
| VCN 3 | Navi 2x, Van Gogh, Rembrandt, Raphael, Mendocino | y AV1 (menos 3.0.33) | igual (3.0.33 no trae codificador) |
| VCN 4 y 5 | Navi 3x y 4x, Phoenix, Strix | igual | y AV1 (8 y 10 bits) |

- El JPEG no lleva microcódigo. De VCN 2.0 a 5.0 tiene energía y anillo propios y anda en los dos
  caminos de arranque. El de VCN 1 (`jpeg1`) va dentro del motor de video: necesita su microcódigo, no
  trabaja a la vez que el video (cada uno espera al otro) y, si se cuelga, se apaga el motor entero.
- Sesiones: cada códec de decodificar tiene su contexto, sus mensajes y sus referencias; el motor se
  enciende con el primero y se apaga con el último o al dormir. Un trabajo a la vez, con plazo; si no
  termina, el motor se apaga, las sesiones se abren otra vez y falla con los registros.
- Lo que entra al decodificador se lee con `video-flujo`; lo que no cuadra se rechaza antes de mandar.
- Codificar: cuadros I y P con una referencia, sin cuadros B, hasta 4096×2304 a 30 cuadros por segundo,
  con cuantizador fijo (0 a 51; 1 a 255 en AV1), tasa constante o variable. El origen es un búfer del
  cuadro entero. El motor escribe la rebanada o el cuadro y el módulo antepone las cabeceras de
  secuencia a los cuadros clave (en AV1, además el delimitador a todos).
- JPEG: básico de 8 bits, 4:2:0, a un búfer `Nv12`: la luz primero y el color a `paso` × (alto
  redondeado a 16) bytes. `flujo_jpeg` recorre el cuadro, rechaza lo que el motor no lee y lo arma de
  nuevo sin lo ajeno; el tamaño se comprueba contra el búfer. Con error o plazo vencido (5 s) el motor se
  apaga; si no se deja, su memoria se retiene y no se usa más.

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
- `base/memoria.rs#Vram`, `arranque.rs#arrancar` y `vcn/flujo_jpeg.rs#revisar`: ver las zonas protegidas. Cada parte
  tiene además las suyas en su declaración.

## Dónde tener más cuidado
- La gráfica no tiene reinicio de función, y el de bus arrastraría al USB: volver a
  cargar el módulo sin reiniciar la máquina no está garantizado.
- Una rebanada de memoria no se puede quitar: quien destruye un búfer y lo sigue
  mapeado puede ver lo que después se reparta en ese tramo.
- El tamaño de una memoria que llena el motor de video sale de la alineación con que él escribe, no de la
  del flujo ([E-412](../errores/E-412.md)).

### Lo que falta
- La mudanza al módulo (2026-12-25), las demás AMD y el JPEG (2026-12-26), y la energía y el video
  comprimido (2026-12-27) no se han compilado ni probado.
- **En toda gráfica que no sea Renoir, Lucienne, Cezanne o Barceló:**
  - Cambiar de modo, encender un conector apagado, apagar una pantalla, segundo plano, curva de color y
    sonido por el cable: `NoSoportado`, antes de tocar nada.
  - Triángulos y órdenes de clientes en RDNA: `motores` vacío y contestan que no están. Lo demás de los motores, en
    [video-motores](video-motores.md). Escritos el 2026-12-27, sin compilar ni probar.
  - DCN 2.0.1, 2.0.3, 3.1.3 y 4.2, una salida que junta más de dos partes, más de cuatro tuberías en uso, el BIOS por la tabla VFCT y la
    tabla de descubrimiento en memoria del sistema: no arranca y sigue la imagen básica.
- **Energía:**
  - Las funciones del procesador de energía de Vega 10, 12 y 20 (SMU 9) no se ponen en marcha: quedan los
    relojes de arranque. Lo de Navi está escrito sin compilar ni probar en una tarjeta.
  - En la tabla de potencia no se corrigen los relojes de memoria de las Navi 14 de Apple.
  - Los relojes de la memoria y de la pantalla quedan en su máximo hasta que la pantalla avise cuándo
    cambiarlos; las curvas propias de reloj y voltaje (overdrive) no se tocan.
  - `ControladorVideo` no tiene métodos para el ventilador, el límite de consumo, los topes de reloj,
    GFXOFF, BACO ni la descarga: existen en `smu/tarjeta.rs` y nada del módulo los llama salvo el perfil
    de carga y las medidas.
  - Perfiles en las integradas y GFXOFF de Raven: `NoSoportado`.
- **Video comprimido:**
  - UVD y VCE de Vega se dan por encendidos.
  - JPEG a otro muestreo, progresivo o sin tablas: falla con su motivo.
  - Solo la primera instancia de VCN; VCN 2.5, 2.6, 4.0.3 y 5.0.1 (de centro de datos) no se manejan.
    Sin modo de energía dinámica (DPG), interrupciones ni timbres: se consulta.
  - Decodificar: el grano de película de AV1 no se aplica y repetir un cuadro ya decodificado falla.
  - Codificar: cuadros B, varias rebanadas o mosaicos, VBAQ y pre-codificación, control de la tasa de
    cuadros (se cuenta a 30), recortar el origen y, en el VCE, H.265. Las capacidades se anuncian sin
    mirar la versión del firmware: si no la admite, abrir falla.
- Varias pantallas a la vez, matriz de color, HDR, frecuencia variable, DSC, MST y brillo:
  `aplicar` y lo demás contestan `NoSoportado`.
- La pantalla no lee la memoria importada de otra gráfica: hay que copiarla. El servicio `video` todavía no usa `importar`.

## Pruebas
Las de cada parte, por `ControladorVideo::probar`, en la sección «video» de
[inicio](inicio.md).
