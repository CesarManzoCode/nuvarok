---
id: ctl-video-amdgpu
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/amdgpu
depende_de: [biblioteca, controlador, pantalla, video, video-atom, video-pantalla, video-gpu, video-motores, video-aceleracion, video-dibujo]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-045, D-052]
errores: [E-193, E-201, E-272, E-411]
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
(`1002:1638`, la de la máquina de César) y Barceló van enteras; las demás tienen la pantalla entera,
medidas y sus motores. Sus partes: [video-pantalla](video-pantalla.md),
[video-gpu](video-gpu.md), [video-motores](video-motores.md), [video-aceleracion](video-aceleracion.md),
[video-dibujo](video-dibujo.md), [video-atom](video-atom.md) y el audio de la salida
([sonido](sonido.md)). Investigación: [I-048](../investigacion/propia/I-048.md),
[I-087](../investigacion/externa/I-087.md) e [I-123](../investigacion/externa/I-123.md).

## Qué hace y qué promete

### Orden del código (`src/`)
Por bloque de hardware y versión: `dcn` (pantalla; `v2_1` sirve a todas con las tablas de `dcn`), `gfx/v9` (gráficos, cómputo, 2D y
dibujo), `gmc/v9` (memoria), `sdma/v4` (copias), `psp/v12`, `smu/v12`, `ih/v4`. Común a
todas: `base` (aparato, tabla de descubrimiento, BIOS, memoria), la biblioteca
[video-atom](video-atom.md) y `gpu` (anillos,
paquetes, sucesos). `motor`: los motores de las que no van por `arranque`. `arranque` los pone en marcha y `controlador_video` los presenta como
`ControladorVideo`. `vcn` tiene el decodificador JPEG.

### Qué camino toma cada gráfica
`controlador_video::iniciar` elige por el número PCI: las cuatro de arriba van por `arranque`; toda
otra gráfica AMD, por `arranque_general`, que la reconoce por la versión de su bloque de gráficos
(`base/chips.rs`), de Vega 10 a Navi 48.
- Lo desconocido, y toda AMD anterior a Vega, se rechaza sin haber escrito nada en el aparato: sigue
  la imagen básica. También si el firmware muestra una imagen que no se entiende y su BIOS no deja poner otra.
- **Una versión nueva** se agrega a las tablas de `dcn/` y `motor/`, elegida por la tabla de descubrimiento. No se cambia lo
  que corre en la Cezanne para que sirva a otra.

### Las que no son Renoir ni Cezanne (`arranque_general.rs`)
- **Pantalla:** la misma de la Cezanne: modos, conectores apagados, varias pantallas, MST, DSC, HDMI 2.1,
  frecuencia variable, HDR, brillo, planos, cursor y sonido. Ver [video-pantalla](video-pantalla.md). Si no se puede
  tomar entera, queda la señal del firmware, y el informe dice por qué. Si tampoco hay señal, o el chip no tiene motor de
  pantalla, entra sin conectores: sirve para trabajar y no para mostrar.
- **Motores:** arrancan en cuanto se puede leer su microcódigo ([video-motores](video-motores.md)). Con ellos, el 2D va por la
  gráfica; en Vega y Raven, también el dibujo. Mientras tanto, o si fallan, el 2D va por el procesador.
- **Avisos de la pantalla** (blanqueo, monitor que se enchufa o que llama): los trae el anillo de interrupciones de los
  motores, así que empiezan cuando ellos terminan de arrancar; entonces se dice una vez que miren los conectores. Sin motores, el servicio
  tiene que preguntar.
- **Medidas** (`smu/energia.rs`): tabla del procesador de energía en Van Gogh, Rembrandt, Raphael,
  Mendocino, Phoenix y Strix; sensor y dos mensajes en Raven y Picasso; en las tarjetas, temperatura,
  y vueltas del ventilador solo con SMU 11.
- **Desconexión:** una tarjeta que se lee todo unos se da por `ausente`.
- **Dormir:** al volver, si la memoria de video no se conservó, una tarjeta sin iniciar se enciende con la orden de su BIOS,
  cada salida se enciende de cero con lo que mostraba y los motores arrancan otra vez.

### Decodificador JPEG (`vcn/`)
Solo en las cuatro integradas de `arranque`, con el motor gráfico en marcha. JPEG básico de 8 bits, 4:2:0, a un búfer
`Nv12`: la luz primero y el color a `paso` × (alto redondeado a 16) bytes.
- Se enciende con el primer códec y se apaga con el último o al dormir: no toca nada si no se usa.
- `flujo_jpeg` recorre el cuadro, rechaza lo que el motor no lee y lo arma de nuevo sin lo ajeno; el tamaño se
  comprueba contra el búfer antes de mandarlo.
- Un cuadro a la vez, con 5 s de plazo. Con error o plazo vencido el trabajo falla con los registros y el motor
  se apaga; el siguiente cuadro lo enciende de limpio. Si no se deja apagar, su memoria se retiene y no se usa más.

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

### Lo que falta
- La mudanza al módulo (2026-12-25), las demás AMD y el JPEG (2026-12-26) y la pantalla de todas (2026-12-28) no se
  han compilado ni probado.
- **En toda gráfica que no sea Renoir, Lucienne, Cezanne o Barceló:**
  - Triángulos y órdenes de clientes en RDNA: `motores` vacío y contestan que no están. Lo demás de los motores, en
    [video-motores](video-motores.md).
  - Relojes, consumo, topes, ventilador y reposo (GFXOFF, BACO, BOCO) de las tarjetas; vueltas del ventilador en
    Vega, Navi 3x y 4x: no aparecen en `medidas`.
  - DCN 2.0.1, 2.0.3, 3.1.3 y 4.2, el BIOS por la tabla VFCT y la tabla de descubrimiento en memoria del sistema: no arranca y sigue la imagen básica.
- De la pantalla: lo que dice «Lo que falta» de [video-pantalla](video-pantalla.md).
- Video comprimido: `NoSoportado` todo lo que no sea leer JPEG 4:2:0 en las cuatro integradas. Un JPEG progresivo, sin sus
  tablas de Huffman o con otro muestreo falla con su motivo.
- El servicio `video` todavía no ofrece los códecs a los programas.
- La pantalla no lee la memoria importada de otra gráfica: hay que copiarla. El servicio `video` todavía no usa `importar`.

## Pruebas
Las de cada parte, por `ControladorVideo::probar`, en la sección «video» de
[inicio](inicio.md).
