---
id: sonido
tipo: declaracion
capa: pieza
codigo: usuario/sonido
depende_de: [comun, biblioteca, aparatos, administrador, programas, llamadas, energia, video]
decisiones: [D-011, D-012, D-021, D-029, D-030, D-035, D-045, D-052, D-059]
errores: [E-009, E-023, E-045, E-046, E-186, E-187, E-188, E-189, E-190, E-288]
zonas_protegidas:
  - ruta: usuario/sonido/src/controlador.rs#reiniciar
    huella: ""
    motivo: "Orden de reinicio del controlador: CORB, RIRB e interrupciones apagados, CRST en 0 y esperar a que lea 0, CRST en 1 y esperar a que lea 1, esperar a los códecs (STATESTS) y recién entonces encender UNSOL. Cambiar el orden deja códecs sin avisar o respuestas que llegan a un CORB y un RIRB que todavía no están armados."
  - ruta: usuario/sonido/src/flujo.rs#actualizar
    huella: ""
    motivo: "Mantiene la posición del DMA, cuenta los vacíos, pone a cero lo ya sonado (detrás de la guarda), devuelve la escritura delante del DMA en un límite de cuadro tras un vacío y detecta el DMA atascado. Si se limpia delante de la guarda se pisa lo que el FIFO del controlador todavía está trayendo; si no se limpia, un cliente atrasado produce un eco del búfer; si la escritura queda en medio de un cuadro, los canales se cruzan (E-190)."
  - ruta: usuario/sonido/src/mezcla.rs#mezclar
    huella: ""
    motivo: "La posición que ve cada cliente sale de las marcas (hasta dónde del anillo llega lo ya tomado de cada flujo) y la mezcla solo espera a un cliente atrasado mientras quedan más de 20 ms por sonar. Cambiarlo da posiciones que adelantan al altavoz, vacíos falsos o silencio en todos por uno."
  - ruta: usuario/controladores/video/amdgpu/src/dcn/v2_1/audio.rs#encender
    huella: ""
    motivo: "Las muestras van silenciadas hasta que el reloj, el formateador y el extremo están programados, y la presencia del extremo se apaga antes de escribirlo y se enciende al final: es lo que hace que el códec avise con los datos completos."
  - ruta: usuario/sonido/src/ruta.rs#aplicar_volumen
    huella: ""
    motivo: "Tope de volumen: el amplificador que lleva el volumen nunca pasa de 0 dB (el valor crudo máximo es el desplazamiento del amplificador) y los demás van a 0 dB. Subir el tope deja pasar ganancia positiva a los audífonos y altavoces de César."
  - ruta: usuario/sonido/src/memoria_dma.rs#vaciar_cache
    huella: ""
    motivo: "El DMA del controlador no se supone coherente con la caché del procesador (el aparato puede ir sin espionaje): lo que se escribe para el aparato se vacía de la caché después, y lo que el aparato escribió se invalida antes de leerlo. Quitarlo hace que el aparato lea muestras viejas o que se lea una respuesta vieja del RIRB."
---

# sonido

Servicio de sonido de modo usuario (`usuario/sonido`, crate `sonido`,
programa `sonido.elf` del paquete de arranque): manejador de controladores
Intel HD Audio. Es la pieza de sonido de [D-030](../decisiones/D-030.md), y
vive en modo usuario sobre los mecanismos que da el núcleo
([D-021](../decisiones/D-021.md), [D-029](../decisiones/D-029.md)): MMIO
(`AparatoBar`), MSI o INTx (`AparatoInterrupcion`), DMA con IOMMU
(`AparatoDominioDma`, `MemoriaContigua`, `DominioFijar`) y el
[administrador](administrador.md), al que le pide sus aparatos. No usa
llamadas nuevas. Investigación: [I-029](../investigacion/externa/I-029.md).

Máquina de César: AMD Ryzen HD Audio (`1022:15e3`, códec analógico de la
ASUS PRIME A320M-K) y audio HDMI/DP de la gráfica integrada (`1002:1637`).
El código no depende de esos dos modelos: toma todo aparato de clase 0x04,
subclase 0x03 que el administrador liste. Nunca pide otra clase y
no toca nada fuera de lo que el administrador le entrega.

## Qué hace y qué promete

Reproduce y captura sonido: varios clientes a la vez, cada uno en su formato y
con su volumen, por la salida que pidan o por la preferida del momento. Son dos
partes: el servicio `sonido` (los controladores HD Audio y sus códecs) y
`usuario/controladores/video/amdgpu/src/dcn/v2_1/audio.rs`, que enciende en la gráfica el audio de la salida
HDMI o DisplayPort y que llama el servicio de [video](video.md)
([D-052](../decisiones/D-052.md)).

### Arranque
Todo el servicio es la función de biblioteca `sonido::servir(canal, aparatos)
-> i64` (`manejador.rs`; el bucle `atender` vive ahí): no vuelve mientras el
servicio viva y devuelve `-(Error)` si no puede arrancar. La llama `main.rs`
(el programa `sonido.elf`) o, si los controladores de audio comparten grupo de
aislamiento con los aparatos de otro manejador, el
[anfitrion](anfitrion.md), que la corre en un hilo
([E-045](../errores/E-045.md), [E-046](../errores/E-046.md)). `sonido::usa`
dice qué aparatos maneja (clase 0x04, subclase 0x03); la usa el anfitrión.
En la máquina de César sus dos funciones están en grupos propios y corre como
programa propio.

Como programa propio lo lanza `inicio` con `biblioteca::lanzar`. Su mensaje
inicial trae dos canales (`papel::CANAL`): `aparatos`, una conexión nueva con
el administrador (`administrador::Cliente::conectar`, entregada con
`Cliente::en_canal`), y `sonido`, su primera conexión con un cliente. Si falta
alguno, `main.rs` escribe qué faltó y termina con `-(NoEncontrado)`.

Por cada controlador HDA que el administrador lista (no retirado ni
desconocido; hasta 15) lo pide por su nombre y hace, en este orden
(`controlador.rs`): mapea el BAR 0; arma su dominio DMA; enciende el bus
maestro; lo reinicia (CRST) y espera a los códecs (STATESTS, hasta 150 ms);
arma CORB y RIRB (256 entradas si el aparato lo ofrece) en una página de DMA
con IOMMU; busca la mejor interrupción (MSI, después INTx, si no, sondeo cada
100 ms) y la vincula al puerto del servicio; prueba un verbo y, si el CORB no
responde, cambia al comando inmediato (`ICOI`/`ICII`); recorre cada códec;
arma las rutas; y enciende las interrupciones del controlador (global, de
códecs y de los flujos abiertos).

### Códecs y rutas (`codec.rs`, `ruta.rs`)
- Por cada códec presente: vendedor, revisión, grupos de función; el grupo de
  audio se pone en D0 y se espera su estado; por cada widget: capacidades,
  lista de conexiones (con rangos), amplificadores (propios o los del grupo),
  PCM y formatos de los conversores, y capacidades y configuración por defecto
  de los pines. Un verbo sin respuesta se anota (con registros) y se sigue;
  ocho seguidos detienen ese códec.
- **Salidas.** Cada pin de salida con conexión según su configuración y
  dispositivo de salida (o HDMI/DP) recibe una ruta hasta un conversor de
  salida (profundidad máxima 8; primero conversores sin usar). El nombre sale
  de su configuración (dispositivo, color, ubicación). Tipos: salida de línea,
  altavoz, audífonos, S/PDIF, HDMI, DisplayPort.
- **Entradas.** Cada pin de entrada con un conversor de entrada desde el que se
  llegue a él; se arman (pin, selección, amplificadores sin silencio,
  polarización de micrófono) si no están desconectadas. En un mezclador de la
  ruta se silencian las entradas que no son de ella
  ([E-188](../errores/E-188.md)).
- **Conexión de cada pin.** `GET_PIN_SENSE` (con el disparo previo si el pin
  lo pide): `CONECTADA`, `DESCONECTADA`, `FIJA` (conectividad de función fija)
  o `NO_DETECTABLE`. La presencia es el bit 31 y sin él no se lee nada más
  ([E-186](../errores/E-186.md)). En HDMI/DP hace falta además el ELD: un códec
  estándar lo anuncia con el bit 30; los de AMD no usan ese bit ni ese ELD
  ([E-187](../errores/E-187.md)). Los pines con detección y aviso posible quedan
  armados para avisar por respuesta no solicitada; al llegar una, el servicio
  vuelve a medir los pines de ese códec y avisa a los suscriptores si algo
  cambió.
- **`REVISAR`** (un cliente lo pide): recorre los códecs que hayan aparecido
  en `STATESTS`, vuelve a leer la configuración de los pines HDMI/DP (la pone
  la gráfica y puede cambiar cuando el video enciende el audio), arma las
  salidas nuevas y mide cada pin. Una salida HDMI que aparece después de
  arrancar queda utilizable sin reiniciar el servicio.
- Las salidas conectadas o fijas se arman al arrancar (selección, pin,
  EAPD, amplificadores); las demás, al conectarse o al abrir un flujo.
- **Predeterminada**: audífonos conectados; si no, altavoz fijo, salida de línea
  conectada, HDMI/DP, S/PDIF, otra conectada y, sin nada conectado, la primera
  que se pueda usar. Al cambiar, los flujos abiertos en `PREDETERMINADA` pasan a
  la nueva (lo que estaba en el anillo anterior se da por sonado) y los
  suscriptores reciben el aviso.

### Volumen (`ruta.rs#aplicar_volumen`)
0 a 100 sobre el amplificador de la ruta con más pasos (a igualdad, el más
cercano al conversor); 100 es 0 dB y no se pasa de ahí; el resto de los
amplificadores de la ruta va a 0 dB y sin silencio. El silencio se pone en el
amplificador del pin si este puede silenciar; si no, en el del volumen. Cada
salida arranca en 50. La respuesta de `VOLUMEN` trae en el texto los dB
resultantes.

### Mezcla (`mezcla.rs`, `conversion.rs`)
- Un cliente puede pedir de 4 a 384 kHz, 8, 16, 20, 24 o 32 bits (20, 24 y 32
  viajan en 4 bytes, justificados a la izquierda) y de 1 a 16 canales: el
  servicio convierte.
- Cada salida con flujos tiene **un** flujo del controlador. Su formato sale de
  lo que declara el conversor (y el monitor en HDMI/DP): la mayor precisión
  (24, 32, 20, 16, 8 bits); en analógico, estéreo y la frecuencia del primer
  cliente si se puede; en HDMI/DP, 2 canales o los 6 u 8 que pida el primero, y
  su frecuencia si es de 48 kHz o menos, si no 48 kHz.
- Conversión de cada flujo, en este orden: canales (matriz; lo que no tiene
  altavoz se reparte al frente con −3 dB; en HDMI/DP las ranuras van en el
  orden de CEA-861), frecuencia (filtro de seno cardinal con ventana, 32
  coeficientes o más al bajar, posición como fracción exacta), volumen propio
  (medio decibel por paso, 100 no atenúa) y suma con saturación.
- La mezcla va unos 60 ms por delante del DMA. Mientras quedan más de 20 ms por
  sonar, espera al cliente atrasado; por debajo, le pone silencio y le cuenta
  un vacío. Cada cliente tiene unos 200 ms de cola sin mezclar; un flujo nuevo
  entra al juntar 20 ms.
- `VACIAR` marca el fin: `TERMINADO` cuando lo último ya salió del anillo (más
  5 ms del FIFO). `POSICION` da bytes del cliente que ya sonaron, aceptados y
  vacíos. Tras 500 ms sin nada que sonar el DMA se detiene; al cerrarse el
  último flujo se suelta.
- El servicio mezcla y captura cada 5 ms y en cada petición e interrupción.

### Captura (`captura.rs`)
- `ENTRADAS` las lista. `ABRIR_CAPTURA` arma un flujo de entrada del
  controlador (los de entrada y, si no quedan, los bidireccionales) en el
  formato del conversor; varios clientes leen la misma entrada, cada uno en su
  formato y con su volumen. Un conversor lo usa una entrada a la vez.
- `LEER` entrega lo capturado (hasta 12 KiB por vez). Cada cliente tiene un
  segundo de cola; lo que no lee a tiempo se pierde y se cuenta.
- `VOLUMEN_ENTRADA` usa todo el recorrido del amplificador de captura de la
  ruta; arranca en 0 dB.

### El flujo del controlador (`flujo.rs`)
- Una página de BDL y un anillo de ocho fragmentos de unos 20 ms cada uno sea
  cual sea el formato ([E-189](../errores/E-189.md)), múltiplos de 128 y de un
  cuadro, con interrupción por fragmento. Antes de empezar se comprueba por
  lectura que el conversor guardó el número de flujo y el formato.
- **Si el DMA no avanza en 150 ms** el flujo se detiene y sus clientes reciben
  en la siguiente petición la causa completa (registros del descriptor y del
  conversor, sensor del pin).

### Audio HDMI/DP
**En el códec** (`hdmi.rs` para los estándar, `amd.rs` para los de AMD): de un
códec estándar se lee el ELD byte a byte y al abrir se manda el infoframe de
audio (suma de comprobación y asignación de canales), la cuenta de canales y
las ranuras. De uno de AMD (`1002`) se leen por sus verbos los altavoces, los
descriptores, la identificación del monitor y el retraso; al abrir se fijan
cuenta de canales, ranuras de a una, rampa, asignación de canales, sin mezcla
hacia abajo ni HBR, y el infoframe lo arma la gráfica. Con presencia y sin
descriptores se supone el audio básico (PCM estéreo, 32, 44,1 y 48 kHz, 16
bits) y el aviso lo dice.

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

Sin presencia la salida figura `utilizable = 0` y su aviso trae el valor crudo
del sensor; `ABRIR` devuelve `NoSoportado` con ese texto.

### Energía (`reposo.rs`, `controlador.rs#retomar`, `flujo.rs#reprogramar`)
El servicio se suscribe a los eventos de energía con
`biblioteca::energia::oyente("sonido")` al arrancar (`main.rs` llama antes a
`energia::iniciar_desde`; en el [anfitrion](anfitrion.md) lo hace el
anfitrión una vez y cada servicio su oyente). El oyente se observa en el
puerto del servicio con la clave `CLAVE_ENERGIA` (0; las de los controladores
son 1..=15 y las de las conexiones empiezan en 16). Sin recurso de energía el
servicio corre igual, lo dice en su informe y en la consola, y no se
suscribe (`suscrito` = 0).
- **`SUSPENDIENDO`**: detiene los flujos del controlador que corren (salida y
  captura) (`RUN` = 0, cada uno queda
  pausado con lo que le falta), deja de tocar los controladores
  (las peticiones que los usarían reciben `Ocupado` con la causa; las
  interrupciones se ignoran) y da su conformidad (`confirmar`).
- **`REANUDADO`** (S3, S4 o suspensión o hibernación cancelada: no hay forma
  de saber si el firmware reinició el aparato, así que se comprueba). Por
  cada controlador, `razon_para_retomar` revisa `GCTL.CRST`, el CORB y el RIRB
  en la memoria de DMA propia y encendidos, y `INTCTL.GIE`:
  - si lo conserva, pide otra interrupción (la del aparato se pierde con su
    configuración PCI), enciende las interrupciones y arranca los flujos
    pausados donde iban;
  - si no, lo vuelve a tomar (`retomar`): bus maestro, reinicio (CRST), CORB y
    RIRB en la memoria de DMA que ya tenía fijada, interrupción nueva y prueba
    de verbos, y exige que los códecs de antes sigan en `STATESTS`. Cada códec
    vuelve a D0 y debe decir el mismo vendedor (`Codec::reponer`). Se repite lo
    que el servicio había hecho en los códecs: el aviso de presencia de cada
    pin, las rutas de salida y de entrada que estaban preparadas (con el
    volumen y el silencio) y, por cada mezcla y captura, el conversor
    (potencia, formato, número de flujo y canal, digital, audio HDMI/DP)
    comprobando que lo escrito quedó. El audio de la gráfica lo repone el
    video. Cada flujo se vuelve a
    programar (descriptor, BDL en su memoria, `flujo.rs#reprogramar`), se pone
    al comienzo del anillo lo que le faltaba por sonar (`realinear`; los
    contadores del cliente no cambian) y se arranca si corría. Al final se
    vuelven a medir los pines con aviso para avisar a los suscriptores lo que
    cambió.
  - Lo que no se pudo reponer deja el flujo detenido con su avería completa
    (la recibe el cliente en su próxima petición) y el controlador, con su
    causa en el informe (`energía:` y `FALLO:`) y en la consola
    ([D-035](../decisiones/D-035.md)); el servicio no cae.
- Un verbo en vuelo cuando el controlador pierde su configuración no se da por
  respondido: `verbo_corb` comprueba `GCTL.CRST` y `CORBLBASE` antes y durante
  la espera y falla con la causa; un flujo que corría y ya no tiene `RUN` se
  marca interrumpido y espera a `REANUDADO` en lugar de declararse atascado.
- El registro de energía (`SUSPENDIENDO`, `REANUDADO` por controlador, qué se
  repuso y qué falló; hasta 64 renglones) sale en el informe como líneas
  `energía:`. `anotar_reanudado` cuenta en el `InformeEnergia` si hubo que
  volver a tomar algún controlador y si algo falló.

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
| `CONECTAR` (11) | una manija de canal | —; otra conexión |
| `ENERGIA` (12) | — | 40 bytes de `biblioteca::energia::InformeEnergia` tras la cabecera (`suscrito`, suspensiones, reanudaciones, retomados, fallidos) |
| `REVISAR` (13) | — | `cantidad` de cambios |
| `ENTRADAS` (14) | — | `cantidad` × `Entrada` (72 bytes) |
| `ABRIR_CAPTURA` (15) | `id` entrada, `frecuencia`, `bits`, `canales` | `valor` flujo, `a` bytes de la cola |
| `LEER` (16) | `id` flujo, `valor` bytes como máximo | `valor` bytes + muestras, `a` entregados, `b` capturados, `c` perdidos |
| `VOLUMEN_FLUJO` (17) | `id` flujo, `valor` 0..=100 | `valor` aplicado |
| `VOLUMEN_ENTRADA` (18) | `id` entrada, `valor` 0..=100 | `valor` aplicado; texto con los dB |

Errores del servicio: `NoEncontrado` (salida, entrada o flujo), `Ocupado`
(conversor en uso), `NoSoportado` (salida sin un formato que sirva, o HDMI/DP
sin lo que necesita), `ArgumentoInvalido` (formato imposible), `SinRecursos`
(no quedan flujos en el controlador), `Ocupado` también entre
`SUSPENDIENDO` y `REANUDADO` (pedir de nuevo), `SinDerechos` (flujo de otra
conexión), `Hardware` (el aparato no respondió o no guardó lo escrito), todos
con el texto completo. Un flujo queda ligado a la conexión que lo abrió: al
cerrarse, se cierran sus flujos.

El **informe** (`informe.rs`) lista controladores (GCAP, interrupción
usada, verbos enviados y sin respuesta, notas del arranque), códecs, una línea
por widget (con la conexión de cada pin y su sensor), salidas con su ruta,
ELD, avisos, la predeterminada, entradas, mezclas, capturas, flujos de los
clientes, el registro de energía y cada `FALLO`.

### Cliente (`sonido::Cliente`)
`salidas`, `entradas`, `revisar`, `informe`, `volumen`, `silencio`,
`volumen_entrada`, `abrir` → `Flujo` (con `escribir`, `escribir_todo`,
`volumen`, `posicion`, `pedir_vaciado`, `vaciar`, `cerrar`), `abrir_captura` →
`Captura` (con `leer`, `cerrar`); los dos se cierran al soltarlos; `suscribir` →
`Suscripcion`, `conectar`, `energia`, `en_canal`; `tono` genera un tono
senoidal en el formato pedido.

**Mediciones** ([medicion](medicion.md), opción de arranque `medir`): cada vez que un flujo se queda sin datos.

Los avisos a un suscriptor lento se guardan en su buzón y salen cuando hay lugar; solo se le quita si cierra o si su buzón está en el tope. ([E-288](../errores/E-288.md); 2026-12-23, escrito, sin probar en la máquina real).

## Se toca libremente
- Los textos, los nombres de pines, la latencia y las colas (`mezcla.rs`,
  `captura.rs`), el tamaño y la cantidad de fragmentos (`flujo.rs`), el volumen
  inicial, el orden de preferencia de la predeterminada, los plazos de espera y
  los 5 ms de vigilancia.
- `MAX_TEXTO_RESPUESTA`, `MAX_BYTES_ESCRITURA` y `MAX_BYTES_LECTURA` (tienen
  que caber en la respuesta que `CanalLlamar` acepta, 16 KiB).

## No tocar sin revisar
- `controlador.rs#reiniciar`: el orden del reinicio.
- `flujo.rs#actualizar`: posición, guarda, limpieza, alineación tras un vacío y
  atasco.
- `mezcla.rs#mezclar`: las marcas de posición y cuándo se deja de esperar.
- `ruta.rs#aplicar_volumen`: el tope de 0 dB.
- `memoria_dma.rs#vaciar_cache`: la coherencia de la caché con el DMA.
- `dcn/v2_1/audio.rs#encender` del módulo: silenciar, programar, presencia y sonar, en ese
  orden; lo que se escribe a un registro compartido conserva los bits ajenos.
- Las disposiciones de `Peticion`, `Respuesta`, `Salida`, `Entrada` y
  `EventoSalida` (tamaños comprobados al compilar): las comparten el servicio y
  sus clientes.

## Dónde tener más cuidado
- **La mezcla, la captura, la conversión de frecuencia, el audio de HDMI/DP y
  la reanudación no están probados en la máquina real.** En especial: que el
  audio que enciende el video llegue al códec `1002:aa01` (presencia, aviso y
  descriptores) y que suene; y si `SDnLPIB` es fiable en los dos
  controladores.
- **HDMI depende del video.** Si el servicio de video no deja el audio
  encendido en la salida, la HDMI figura sin presencia.
- **Volumen.** Un tono de prueba es de −18 dBFS con el volumen a la mitad del
  recorrido hasta 0 dB; aun así sale por audífonos y altavoces reales.
- **Un solo hilo.** Un verbo lento (hasta 5 ms sin respuesta) o la conversión
  de muchos flujos frenan a los demás; la mezcla aguanta unos 40 ms de atraso.
- **Un cliente lento de HDMI con más canales que el primero** se mezcla a los
  canales con que se abrió la salida.
- **`CLAVE_ENERGIA` (0)** no puede coincidir con la de un controlador
  (`1 + índice`) ni con la de una conexión (desde 16).
- **El administrador reparte por grupo de aislamiento.** Las dos funciones de
  audio de la gráfica pueden estar en el mismo grupo que ella; el servicio las
  pide por una sola conexión, como exige el administrador. Si el grupo lo
  comparte con aparatos de otro manejador, el servicio corre en el
  [anfitrion](anfitrion.md) con él (un proceso, un dueño).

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
