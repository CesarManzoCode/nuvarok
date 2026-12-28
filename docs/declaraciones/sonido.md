---
id: sonido
tipo: declaracion
capa: pieza
codigo: usuario/sonido
depende_de: [comun, biblioteca, aparatos, administrador, programas, llamadas, energia, video, controlador, catalogo, codec-hda, ctl-sonido-hda, hda-comun]
decisiones: [D-011, D-012, D-021, D-029, D-030, D-035, D-045, D-052, D-059, D-061]
errores: [E-009, E-023, E-045, E-046, E-186, E-187, E-188, E-189, E-190, E-288, E-314]
zonas_protegidas:
  - ruta: usuario/controladores-comun/hda/src/controlador_hda.rs#reiniciar
    huella: ""
    motivo: "Orden de reinicio del controlador: CORB, RIRB e interrupciones apagados, CRST en 0 y esperar a que lea 0, CRST en 1 y esperar a que lea 1, esperar a los códecs (STATESTS) y recién entonces encender UNSOL. Cambiar el orden deja códecs sin avisar o respuestas que llegan a un CORB y un RIRB que todavía no están armados."
  - ruta: usuario/controladores-comun/hda/src/flujo.rs#actualizar
    huella: ""
    motivo: "Mantiene la posición del DMA, cuenta los vacíos, pone a cero lo ya sonado (detrás de la guarda), devuelve la escritura delante del DMA en un límite de cuadro tras un vacío y detecta el DMA atascado. Si se limpia delante de la guarda se pisa lo que el FIFO del controlador todavía está trayendo; si no se limpia, un cliente atrasado produce un eco del búfer; si la escritura queda en medio de un cuadro, los canales se cruzan (E-190)."
  - ruta: usuario/sonido/src/mezcla.rs#mezclar
    huella: ""
    motivo: "La posición que ve cada cliente sale de las marcas (hasta dónde del anillo llega lo ya tomado de cada flujo) y la mezcla solo espera a un cliente atrasado mientras quedan más de 20 ms por sonar. Cambiarlo da posiciones que adelantan al altavoz, vacíos falsos o silencio en todos por uno."
  - ruta: usuario/controladores/video/amdgpu/src/dcn/v2_1/audio.rs#encender
    huella: ""
    motivo: "Las muestras van silenciadas hasta que el reloj, el formateador y el extremo están programados, y la presencia del extremo se apaga antes de escribirlo y se enciende al final: es lo que hace que el códec avise con los datos completos."
  - ruta: usuario/controladores-comun/codec-hda/src/ruta.rs#aplicar_volumen
    huella: ""
    motivo: "Tope de volumen: el amplificador que lleva el volumen nunca pasa de 0 dB (el valor crudo máximo es el desplazamiento del amplificador) y los demás van a 0 dB. Subir el tope deja pasar ganancia positiva a los audífonos y altavoces de César."
  - ruta: usuario/controladores-comun/hda/src/memoria_dma.rs#vaciar_cache
    huella: ""
    motivo: "El DMA del controlador no se supone coherente con la caché del procesador (el aparato puede ir sin espionaje): lo que se escribe para el aparato se vacía de la caché después, y lo que el aparato escribió se invalida antes de leerlo. Quitarlo hace que el aparato lea muestras viejas o que se lea una respuesta vieja del RIRB."
---

# sonido

Servicio de sonido de modo usuario (`usuario/sonido`, crate `sonido`,
programa `sonido.elf` del paquete de arranque). Es la pieza de sonido de
[D-030](../decisiones/D-030.md), y vive en modo usuario sobre los mecanismos que
da el núcleo ([D-021](../decisiones/D-021.md), [D-029](../decisiones/D-029.md)) y
el [administrador](administrador.md). No conoce ningún aparato: cada fuente de
sonido es un módulo de la familia `sonido` ([controlador](controlador.md),
[D-061](../decisiones/D-061.md)). Hay los de
[ctl-sonido-hda](ctl-sonido-hda.md) (HD Audio), con el códec genérico de
[codec-hda](codec-hda.md) y módulos de códec por fabricante
(`ctl-sonido-{realtek,conexant,cirrus,idt,via,analog,creative,cmedia,senarytech,hdmi-intel,hdmi-nvidia}`)
y del amplificador [ctl-sonido-cs35l](ctl-sonido-cs35l.md) ([I-110](../investigacion/externa/I-110.md)), el de [USB Audio](ctl-sonido-usb-audio.md)
y los de MIDI ([USB](ctl-sonido-usb-midi.md) y [serie](ctl-sonido-midi-serie.md)).
No tiene los recursos del ACPI ni de las variables de UEFI
([E-423](../errores/E-423.md)): lo que sus módulos usan del equipo se lo lee
quien lo lanza (`del_equipo`, abajo). No usa llamadas nuevas. Investigación:
[I-029](../investigacion/externa/I-029.md), [I-074](../investigacion/externa/I-074.md),
[I-113](../investigacion/externa/I-113.md).

Máquina de César: AMD Ryzen HD Audio (`1022:15e3`, códec analógico Realtek
ALC897, subsistema `1043:87fb`, de la ASUS PRIME A320M-K) y audio HDMI/DP de la gráfica integrada (`1002:1637`).
Toma todo aparato de clase 0x04, subclase 0x03 que el administrador liste, y
además los que el catálogo asigne a la familia `sonido`, PCI o publicados por el
que maneja su bus (USB, I²C, SoundWire, Bluetooth); no toca nada fuera de lo que
el administrador le entrega.

## Qué hace y qué promete

Reproduce y captura sonido: varios clientes a la vez, cada uno en su formato y
con su volumen, por la salida que pidan o por la preferida del momento, y pasa
MIDI. Son dos partes: el servicio `sonido` (con sus módulos) y
`usuario/controladores/video/amdgpu/src/dcn/v2_1/audio.rs`, que enciende en la gráfica el audio de la salida
HDMI o DisplayPort y que llama el servicio de [video](video.md)
([D-052](../decisiones/D-052.md)).

### Arranque
Todo el servicio es la función de biblioteca `sonido::servir(canal, aparatos,
catalogo, del_equipo, vecino_propio) -> i64` (`manejador.rs`; el bucle `atender` vive ahí): no vuelve
mientras el servicio viva y devuelve `-(Error)` si no puede arrancar. La llama
`main.rs` (el programa `sonido.elf`, sin `vecino_propio`) o, si los controladores de audio comparten
grupo de aislamiento con los aparatos de otro manejador, el
[anfitrion](anfitrion.md), que la corre en un hilo
([E-045](../errores/E-045.md), [E-046](../errores/E-046.md)); el anfitrión pasa
`vecino_propio`, que dice qué aparatos del mismo grupo maneja ese proceso (sin
él, un aparato de audio que comparte grupo con otro sin controlador aquí no se
toma). `sonido::usa`
dice qué aparatos conoce por sí mismo (clase 0x04, subclase 0x03). En la
máquina de César sus dos funciones están en grupos propios y corre como
programa propio.

Como programa propio lo lanza `inicio`. Su mensaje inicial trae tres canales
(`papel::CANAL`): `aparatos`, con el administrador; `catalogo`, con el
[catálogo](catalogo.md), y `sonido`, su primera conexión con un cliente. Sin los
de aparatos o sonido termina con `-(NoEncontrado)`; sin el del catálogo corre sin
ningún controlador y lo anota.

### Lo del equipo (`del_equipo`)
Quien lanza el servicio (`inicio`) llama a `sonido::del_equipo::reunir` y le
pasa el resultado como el archivo `sonido-del-equipo` (`papel::PROGRAMA`): el
SMBIOS, la tabla NHLT y, solo si el ACPI describe un CS35L56 o CS35L63, un
TAS2781 o un TAS2563, sus variables de calibración (la lista fija de
`codecs_soc::calibracion`). En las demás máquinas no se llama al firmware por
variables. En un Bay Trail o Cherry Trail cuyo ACPI describe un ES8316 da además
el archivo `sonido-reloj`: solo la página de registros del PMC (con MCFG halla el
puente 00:1f.0 y su base), que el servicio pasa a `ctl-sonido-intel-dsp` en
`Contexto::memorias` (`reloj`); en las demás máquinas no se toca memoria física.
Los amplificadores van soldados: se lee una vez, al lanzar. El
servicio lo entrega en `Contexto::datos` (`equipo`) a `ctl-sonido-codecs`,
`ctl-sonido-intel-dsp` y `ctl-sonido-amd-acp`, y muestra lo que no se pudo leer.
La lectura es la pieza `controlador::del_equipo`, la misma del
[wifi](wifi.md).

### Módulos y componentes (`tarjetas.rs`)
El contrato está en `usuario/controlador/src/familias/sonido.rs`: un módulo es
una **tarjeta** (mueve el audio: `TarjetaSonido`) o un **códec** (pone los
conectores: `CodecSonido`). Solo el servicio llama a los dos; un módulo no llama
a otro. Los aparatos los toma el gestor común (`controlador::gestor`,
[controlador](controlador.md)): pide los candidatos al catálogo, carga el primero
en un hilo aparte y, si falla, prueba el siguiente (hasta 32 tarjetas, numeradas
los PCI en el orden en que los lista el administrador).

**Atiende desde el principio**: no espera a las cargas. Cada tarjeta aparece
cuando termina de cargar, con el aviso a los suscriptores si cambia la
predeterminada. `REVISAR` contesta cuando acaban las cargas en curso (como
mucho a los 4 s), sin frenar a las demás conexiones.

Puesta una tarjeta, el servicio pide sus **hijos** (los códecs de su bus): a
cada uno el catálogo le busca módulo por su identidad y, si no hay o falla, se
le pide a la tarjeta el que trae (`codec_incluido`). Con los códecs recorridos
llama a `unidos` (ahí entran las interrupciones). Un **códec suelto** (tomado por
el gestor, no hijo de una tarjeta) se une a la primera tarjeta cuyo `puerto_para`
diga tenerlo cableado, y espera mientras ninguna lo diga. Los avisos de un
componente que todavía se carga se guardan y se le entregan al quedar puesto. Los
códecs se sueltan siempre antes que su tarjeta; los sueltos sobreviven a ella y
vuelven a esperar.

Lo que aparece y se va: el gestor oye los avisos del administrador y la señal de
retiro de cada aparato. Al retirarse una tarjeta, o si deja de responder, sus
flujos quedan con la causa, sus puntos y puertos MIDI desaparecen (los números
no se reutilizan) y los que seguían a la predeterminada pasan a otra. Un aparato
que sigue presente después de soltarse o de una carga fallida se vuelve a pedir
cada 2 s, hasta 30 veces.

### Puntos, predeterminada y volumen (`servicio.rs`)
- Cada componente dice sus **puntos** (conector, altavoz, micrófono): tipo,
  presencia, modos, latencia. El servicio les da el número que ve un cliente y
  antepone el nombre de la tarjeta. Se vuelven a leer cuando el componente avisa
  que cambiaron y con `REVISAR`.
- **Predeterminada**: audífonos conectados; si no, altavoz fijo, salida de línea
  conectada, HDMI/DP, S/PDIF, otra conectada y, sin nada conectado, la primera
  que se pueda usar. Al cambiar, los flujos abiertos en `PREDETERMINADA` pasan a
  la nueva (lo que estaba en el anillo anterior se da por sonado) y los
  suscriptores reciben el aviso.
- **Volumen**: 0 a 100 por punto; cada salida arranca en 50 salvo que su punto
  diga otra cosa. Lo aplica el componente por hardware y nunca pasa de 0 dB en
  una salida; si el punto dice que no tiene volumen propio, lo aplica la mezcla
  (o el reparto de la captura). El de un altavoz se repite en los amplificadores
  sueltos.

### Mezcla (`mezcla.rs`, `conversion.rs`)
- Un cliente puede pedir de 4 a 384 kHz, 8, 16, 20, 24 o 32 bits (20, 24 y 32
  viajan en 4 bytes, justificados a la izquierda) y de 1 a 16 canales: el
  servicio convierte.
- Cada salida con flujos tiene **un** flujo de su tarjeta; hay tantas mezclas
  como salidas en uso, en una o varias tarjetas. Su formato sale de los modos del
  punto (recortados por lo que admita el enlace): estéreo, o 6 u 8 canales si los
  pide el primer cliente y los hay; la mayor precisión (24, 32, 20, 16, 8 bits);
  la frecuencia del primer cliente si se puede, sin pasar del tope que declare
  el punto. Dos puntos que comparten conversor no suenan a la vez (`Ocupado`).
- Conversión de cada flujo, en este orden: canales (matriz; lo que no tiene
  altavoz se reparte al frente con −3 dB; si el punto pide el orden de HDMI, las
  ranuras van como en CEA-861), frecuencia (filtro de seno cardinal con ventana,
  32 coeficientes o más al bajar, posición como fracción exacta), volumen propio
  (medio decibel por paso, 100 no atenúa) y suma con saturación.
- La mezcla va unos 60 ms por delante del aparato (más, si la tarjeta lo pide).
  Mientras quedan más de 20 ms por sonar, espera al cliente atrasado; por debajo,
  le pone silencio y le cuenta un vacío. Cada cliente tiene unos 200 ms de cola
  sin mezclar; un flujo nuevo entra al juntar 20 ms.
- `VACIAR` marca el fin: `TERMINADO` cuando lo último ya salió del anillo (más la
  latencia del punto y del flujo). `POSICION` da bytes del cliente que ya
  sonaron, aceptados y vacíos. Tras 500 ms sin nada que sonar el flujo de la
  tarjeta se detiene; al cerrarse el último flujo se suelta y se les pide a la
  tarjeta y a sus códecs que ahorren energía (antes de abrir otro, que dejen de
  hacerlo).
- El servicio mezcla y captura cada 5 ms y en cada petición; las tarjetas sin
  interrupción se sondean cada 100 ms.

### Captura (`captura.rs`)
- `ENTRADAS` las lista. `ABRIR_CAPTURA` arma un flujo de entrada de la tarjeta
  en un formato del punto; varios clientes leen la misma entrada, cada uno en su
  formato y con su volumen.
- `LEER` entrega lo capturado (hasta 12 KiB por vez). Cada cliente tiene un
  segundo de cola; lo que no lee a tiempo se pierde y se cuenta.

### MIDI (`midi.rs`)
Los puertos que declare cada tarjeta; los bytes pasan tal cual. Varias
conexiones pueden abrir el mismo puerto; cada una recibe todo lo que llegue
(hasta 4 KiB sin leer; lo más viejo se pierde). Los declaran
[ctl-sonido-usb-midi](ctl-sonido-usb-midi.md),
[ctl-sonido-usb-audio](ctl-sonido-usb-audio.md) y
[ctl-sonido-midi-serie](ctl-sonido-midi-serie.md). Un puerto con `ump` en
`PuertoMidiInfo` no pasa bytes MIDI 1.0 sino paquetes UMP (MIDI 2.0): palabras de
32 bits, el byte bajo primero.

### Audio HDMI/DP
Lo del códec está en [codec-hda](codec-hda.md).

**En la gráfica** (`usuario/controladores/video/amdgpu/src/dcn/v2_1/audio.rs`, DCN 2.1):
`audio::encender(regs, salida, monitor)` para una salida que ya muestra su
modo: reloj de muestras sacado del reloj de píxel (HDMI) o de la referencia de
DisplayPort; formateador de audio del codificador, con N y CTS de la tabla de
HDMI, número de canal en el estado de canal e infoframe (HDMI) o paquetes
secundarios (DisplayPort); extremo de audio (altavoces, hasta 14 descriptores,
identificación del monitor, retraso; las frecuencias multicanal que no caben en
el borrado de la línea no se anuncian) y, al final, presencia y muestras.
`audio::apagar` deshace. No guarda estado: qué extremo usa cada codificador lo
lee de la gráfica. Un DVI (sin HDMI ni flujo DisplayPort) devuelve error.

**La puerta de la gráfica** (`puerta_grafica.rs`; 2026-12-28, escrito, sin compilar ni probar):
con las gráficas de Intel, `PUERTA_GRAFICA` entrega el canal de [video](video.md) que da
`sistema`. Se pide la corriente del audio al abrirlo y antes de reanudar las tarjetas, se suelta
después de suspenderlas, y el reloj de pantalla se le pasa a la tarjeta que saca de él el reloj
de su enlace. Si a una tarjeta le faltaba el códec de la gráfica, una vez por arranque o
despertar, sin flujos abiertos, lo despierta y vuelve a enumerar. Cada aviso de conexión hace
revisar las salidas, y uno de una gráfica que arrancó después vuelve a pedir el reloj y el códec
que faltara. Sin puerta o si `video` muere, todo sigue como sin ella. Solo la abre una conexión
**con mando**: la primera y las que ella marque (`conectar_con_mando`, la de `sistema`).

Por ella `video` pide soltar el sonido de una gráfica que va a apagar: si no suena ni graba nada
por él, se suelta la tarjeta y el gestor no la vuelve a tomar hasta que `video` la devuelve o
cierra el canal; entonces se toma sola. Si no, se contesta por qué.

Sin presencia la salida figura `utilizable = 0` y su aviso trae el valor crudo
del sensor; `ABRIR` devuelve `NoSoportado` con ese texto.

### Energía (`reposo.rs`)
El servicio se suscribe a los eventos de energía con
`biblioteca::energia::oyente("sonido")` al arrancar (`main.rs` llama antes a
`energia::iniciar_desde`; en el [anfitrion](anfitrion.md) lo hace el anfitrión
una vez y cada servicio su oyente), con la clave `CLAVE_ENERGIA` (0). Sin recurso
de energía corre igual y lo dice en su informe y en la consola.
- **`SUSPENDIENDO`**: suspende los códecs y después las tarjetas (que detienen
  sus flujos), deja de tocar el hardware (las peticiones que lo usarían reciben
  `Ocupado`; los avisos de componentes se ignoran) y da su conformidad.
- **`REANUDADO`**: `reanudar` de cada tarjeta; si dice que se volvió a tomar,
  `reanudar` de sus códecs, `reprogramar` de la tarjeta (descriptores de sus
  flujos) y `conectar` otra vez cada flujo abierto; después `continuar`, que
  arranca lo que corría. Lo que no se pudo reponer deja el
  flujo con su avería completa. Una tarjeta que no vuelve se suelta y se pide de
  nuevo ([D-035](../decisiones/D-035.md)).
- El registro de energía (hasta 64 renglones) sale en el informe como líneas
  `energía:`; el `InformeEnergia` cuenta si hubo que volver a tomar algo y si
  algo falló.

### Protocolo (`sonido::{Peticion, Respuesta, Salida, …}`)
Por un canal, con `CanalLlamar`. Cada petición empieza con `Peticion` (32
bytes) y, en `ESCRIBIR`, las muestras (hasta 16 KiB). Cada respuesta con
`Respuesta` (48 bytes: `estado` = 0 o `-(Error)`, `cantidad`, `total`,
`texto_largo`, `valor`, `a`, `b`, `c`) y el texto que diga `texto_largo`
(causa completa de un error, o un trozo del informe).

| Operación | Petición | Respuesta |
|---|---|---|
| `LISTAR` (1) | — | `cantidad` × `Salida` (168 bytes) |
| `ABRIR` (2) | `id` salida o `PREDETERMINADA`, `frecuencia`, `bits`, `canales` | `valor` flujo, `a` bytes de la cola, `b` bytes por escritura que conviene |
| `ESCRIBIR` (3) | `id` flujo + muestras | `valor` bytes aceptados, `total` libres |
| `VOLUMEN` (4) | `id` salida, `valor` 0..=100 | `valor` aplicado; texto con los dB |
| `SILENCIO` (5) | `id` salida, `valor` 0 o 1 | — |
| `POSICION` (6) | `id` flujo | `a` reproducidos, `b` aceptados, `c` vacíos, `valor` estado, `total` libres |
| `VACIAR` (7) | `id` flujo | igual que `POSICION`; marca el flujo para terminar |
| `CERRAR` (8) | `id` flujo | — |
| `INFORME` (9) | `valor` = byte desde el que seguir | trozo de hasta 12 KiB; `total` = largo del informe |
| `SUSCRIBIR` (10) | una manija de canal | —; un `EventoSalida` por cambio de conexión |
| `CONECTAR` (11) | una manija de canal; `valor` 1: solo para tocar | —; otra conexión |
| `ENERGIA` (12) | — | 40 bytes de `biblioteca::energia::InformeEnergia` tras la cabecera (`suscrito`, suspensiones, reanudaciones, retomados, fallidos) |
| `REVISAR` (13) | — | `cantidad` de cambios |
| `ENTRADAS` (14) | — | `cantidad` × `Entrada` (72 bytes) |
| `ABRIR_CAPTURA` (15) | `id` entrada, `frecuencia`, `bits`, `canales` | `valor` flujo, `a` bytes de la cola |
| `LEER` (16) | `id` flujo, `valor` bytes como máximo | `valor` bytes + muestras, `a` entregados, `b` capturados, `c` perdidos |
| `VOLUMEN_FLUJO` (17) | `id` flujo, `valor` 0..=100 | `valor` aplicado |
| `VOLUMEN_ENTRADA` (18) | `id` entrada, `valor` 0..=100 | `valor` aplicado; texto con los dB |
| `MIDI_PUERTOS` (19) | — | `cantidad` × `PuertoMidiInfo` (56 bytes) |
| `MIDI_ABRIR` (20) | `id` puerto | `valor` puerto abierto |
| `MIDI_ESCRIBIR` (21) | `id` puerto abierto + bytes | `valor` bytes aceptados |
| `MIDI_LEER` (22) | `id` puerto abierto, `valor` bytes como máximo | `valor` bytes + lo llegado |

`CERRAR` cierra también un puerto MIDI abierto (comparten numeración).

Errores del servicio: `NoEncontrado` (salida, entrada, flujo o puerto), `Ocupado`
(conversor en uso), `NoSoportado` (salida sin un formato que sirva, o HDMI/DP
sin lo que necesita), `ArgumentoInvalido` (formato imposible), `SinRecursos`
(no quedan flujos en el controlador), los que correspondan a la causa que dé un
módulo (`controlador::fallo::Causa`), `Ocupado` también entre
`SUSPENDIENDO` y `REANUDADO` (pedir de nuevo), `SinDerechos` (flujo de otra
conexión), todos
con el texto completo. Un flujo queda ligado a la conexión que lo abrió: al
cerrarse, se cierran sus flujos.

Una conexión **solo para tocar** (la que `sistema` da a un programa que la pide) lista,
abre, escribe, mira la posición, vacía y cierra flujos de salida, cambia el volumen de los
suyos, se suscribe y da otra igual; lo demás (grabar, MIDI, volumen y silencio de las
salidas, informe, energía, revisar) es `SinDerechos` (2026-12-28, escrito, sin compilar ni
probar). `FlujoPropio` es un flujo que guarda su conexión y `conectar_para_tocar` saca una.

El **informe** (`informe.rs`) lista candidatos y, por cada tarjeta, lo que dicen
ella y sus códecs de sí mismos y de su arranque, salidas con su ruta, ELD y
avisos, la predeterminada, entradas, mezclas, capturas, flujos de los clientes,
puertos MIDI, el registro de energía y cada `FALLO`.

### Cliente (`sonido::Cliente`)
`salidas`, `entradas`, `revisar`, `informe`, `volumen`, `silencio`,
`volumen_entrada`, `abrir` → `Flujo` (con `escribir`, `escribir_todo`,
`volumen`, `posicion`, `pedir_vaciado`, `vaciar`, `cerrar`), `abrir_captura` →
`Captura` (con `leer`, `cerrar`); los dos se cierran al soltarlos;
`puertos_midi`, `abrir_midi`, `escribir_midi`, `escribir_midi_todo` (insiste
hasta 2 s), `leer_midi`, `cerrar_midi`;
`suscribir` →
`Suscripcion`, `conectar`, `energia`, `en_canal`; `tono` genera un tono
senoidal en el formato pedido.

**Mediciones** ([medicion](medicion.md), opción de arranque `medir`): cada vez que un flujo se queda sin datos.

Los avisos a un suscriptor lento se guardan en su buzón y salen cuando hay lugar; solo se le quita si cierra o si su buzón está en el tope. ([E-288](../errores/E-288.md); 2026-12-23, escrito, sin probar en la máquina real).

## Cómo se agrega un códec o un aparato de sonido
La forma común de un módulo está en [controlador](controlador.md) («Cómo se
escribe un módulo»); familia `Sonido`, carpeta `usuario/controladores/sonido/<nombre>/`,
declaración `ctl-sonido-<nombre>.md`.
- **Códec de HD Audio de un fabricante**: el módulo usa la biblioteca
  [codec-hda](codec-hda.md). Reglas `Regla::hda(0xFFFFCCCC)` (fabricante y códec) o `Regla::hda_fabricante`; recibe
  `AparatoModulo::Hda` y devuelve
  `Componente::Codec(CodecGenerico::nuevo(hda, avisos, ARREGLOS))`. Los
  arreglos por modelo de equipo (pines, verbos, coeficientes, GPIO) van en esa
  tabla `Arreglo`, elegidos por el subsistema del códec, el del controlador o su
  fabricante. Si el chip pide algo que la tabla no expresa (su propio
  amplificador, otra secuencia), el módulo envuelve a `CodecGenerico` en un tipo
  suyo que implementa `CodecSonido` y delega lo demás.
- **Aparato que mueve audio** (tarjeta PCI, DSP, USB Audio, Bluetooth):
  implementa `TarjetaSonido`; lo mínimo lo dice el trait. Sus conectores son sus
  `puntos` o sus `hijos`; si el códec cuelga de I²C o SPI, `puerto_para` y
  `modos_enlace`. Si no es PCI, basta con que quien maneja su bus lo publique en
  el [administrador](administrador.md): el servicio lo toma por las reglas del
  módulo (el canal de uno de Bluetooth llega como `AparatoModulo::Otro`).
- **Códec en I²C, SPI o SoundWire**: implementa `CodecSonido`; recibe su bus en
  el `AparatoModulo` (SoundWire: `familias::sonido::soundwire`).
- Lo que el aparato no sepa hacer contesta `no_soportado` y se anota en «Lo que
  falta».

## Se toca libremente
- Los textos, la latencia y las colas (`mezcla.rs`, `captura.rs`, `midi.rs`), el
  volumen inicial, el orden de preferencia de la predeterminada, los plazos y los
  5 ms de vigilancia.
- `MAX_TEXTO_RESPUESTA`, `MAX_BYTES_ESCRITURA` y `MAX_BYTES_LECTURA` (tienen
  que caber en la respuesta que `CanalLlamar` acepta, 16 KiB).

## No tocar sin revisar
- `controlador_hda.rs#reiniciar`: el orden del reinicio.
- `flujo.rs#actualizar`: posición, guarda, limpieza, alineación tras un vacío y
  atasco.
- `mezcla.rs#mezclar`: las marcas de posición y cuándo se deja de esperar.
- `ruta.rs#aplicar_volumen`: el tope de 0 dB.
- `memoria_dma.rs#vaciar_cache`: la coherencia de la caché con el DMA.
- `dcn/v2_1/audio.rs#encender` del módulo: silenciar, programar, presencia y sonar, en ese
  orden; lo que se escribe a un registro compartido conserva los bits ajenos.
- Las disposiciones de `Peticion`, `Respuesta`, `Salida`, `Entrada`,
  `EventoSalida` y `PuertoMidiInfo` (tamaños comprobados al compilar): las
  comparten el servicio y sus clientes.

## Dónde tener más cuidado
- **La mezcla, la captura, la conversión de frecuencia, el audio de HDMI/DP, la
  reanudación, la carga por módulos, el arranque sin espera y el ahorro de
  energía no están probados en la máquina real.** En
  especial: que el audio que enciende el video llegue al códec `1002:aa01`
  (presencia, aviso y descriptores) y que suene.
- **El sonido depende del catálogo**: sin la conexión con él, o sin el módulo en
  `ARRANQUE.PAQ` o `CONTROLADORES.PAQ`, no hay sonido. `ctl-sonido-hda` va en
  `ARRANQUE.PAQ`.
- **Ajustes al arrancar**: quien aplica `sonido.volumen` y `sonido.silencio`
  ([sistema](sistema.md)) pide `REVISAR` si todavía no hay salidas; una tarjeta
  que cargue después de los 4 s queda con su volumen inicial.
- **HDMI depende del video.** Si el servicio de video no deja el audio
  encendido en la salida, la HDMI figura sin presencia.
- **Volumen.** Un tono de prueba es de −18 dBFS con el volumen a la mitad del
  recorrido hasta 0 dB; aun así sale por audífonos y altavoces reales.
- **Un solo hilo.** Un módulo que tarde o la conversión de muchos flujos frenan
  a los demás; la mezcla aguanta unos 40 ms de atraso.
- **Un cliente lento de HDMI con más canales que el primero** se mezcla a los
  canales con que se abrió la salida.
- **Las claves del puerto** (`servicio.rs`): energía 0, conexiones desde 16,
  avisos de componentes desde 2^40 y las del gestor desde 2^50; no pueden
  pisarse.
- **El administrador reparte por grupo de aislamiento.** Las dos funciones de
  audio de la gráfica pueden estar en el mismo grupo que ella; el servicio las
  pide por una sola conexión. Si el grupo lo comparte con aparatos de otro
  manejador, el servicio corre en el [anfitrion](anfitrion.md) con él.

### Lo que falta
- **DSP de Intel ([SOF](ctl-sonido-intel-dsp.md)) y AMD
  ([ACP](ctl-sonido-amd-acp.md)), códecs I²S por I²C o SPI
  ([ctl-sonido-codecs](ctl-sonido-codecs.md)) y SoundWire**: escritos, sin
  probar en ningún aparato.
- **SoundWire**: los periféricos llegan como hijos de su tarjeta; no hay cliente
  para uno publicado en el administrador.
- **Aparato con dos candidatos de familias distintas**: el gestor solo toma el
  que tiene `sonido` como primero.
- **USB Audio y MIDI**: escritos, sin probar con aparatos reales.
- **Módulos de códec**: ninguno está compilado ni probado; la máquina de César
  sigue en el genérico o, con su módulo cargado, por el mismo camino.
- **Ahorro de energía del controlador**: contesta que no está soportado; apagar
  algo suyo (su enlace o sus anillos) perdería los avisos de conexión.
- **Puerta de la gráfica**: la tarjeta del DSP de Intel no vuelve a enumerar el códec de la
  gráfica. Un controlador de Haswell o Broadwell que no arrancó por estar apagado su pozo solo
  se vuelve a intentar con los reintentos del gestor (sin probar).
- **Cambiar de formato una salida abierta** (un monitor que cambia sus
  capacidades mientras suena): la mezcla sigue en el formato con que se abrió.

## Pruebas
Sección «sonido (HD Audio)» de `inicio` (declaración [inicio](inicio.md)),
después de la de video: lanza `sonido.elf` con una conexión al administrador y
su canal; `REVISAR`; muestra el informe completo (exige al menos un controlador
y ningún `FALLO`); lista las salidas y exige una predeterminada; `ENERGIA`
(`suscrito` = 1 y ningún fallo al reanudar); volumen y silencio en la
predeterminada; un segundo de 440 Hz en cada salida analógica conectada o fija
(si no hay ninguna analógica conectada, en la de línea) y en cada HDMI/DP
(bytes aceptados y reproducidos, al menos 900 ms, sin vacíos; una HDMI/DP no
utilizable es «no soportado» con la explicación); dos flujos a la vez en la
predeterminada (440 Hz 48 kHz/16/2 y 660 Hz 44,1 kHz/24/1 al 80 %), que
terminen sin vacíos en menos de 1,9 s; lista las entradas; y captura 0,3 s de
una (la conectada, si hay), exige que no se pierda nada y muestra pico y nivel
eficaz, sin guardar las muestras.

Prueba en la máquina real de César (2026-12-20), con la versión anterior a la
mezcla y la captura: los tonos por la salida analógica sonaron bien; el de
HDMI no se pudo dar porque el sensor del pin 0x03 daba 0x7fffffff
([E-186](../errores/E-186.md)).
