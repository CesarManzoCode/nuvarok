---
id: sonido
tipo: declaracion
capa: pieza
codigo: usuario/sonido
depende_de: [comun, biblioteca, aparatos, administrador, programas, llamadas, energia]
decisiones: [D-011, D-012, D-021, D-029, D-030, D-035, D-045, D-050]
errores: [E-009, E-023, E-045, E-046]
zonas_protegidas:
  - ruta: usuario/sonido/src/controlador.rs#reiniciar
    huella: ""
    motivo: "Orden de reinicio del controlador: CORB, RIRB e interrupciones apagados, CRST en 0 y esperar a que lea 0, CRST en 1 y esperar a que lea 1, esperar a los códecs (STATESTS) y recién entonces encender UNSOL. Cambiar el orden deja códecs sin avisar o respuestas que llegan a un CORB y un RIRB que todavía no están armados."
  - ruta: usuario/sonido/src/flujo.rs#actualizar
    huella: ""
    motivo: "Mantiene la posición del DMA, cuenta los vacíos, pone a cero lo ya sonado (detrás de la guarda) y detecta el DMA atascado. Si se limpia delante de la guarda se pisa lo que el FIFO del controlador todavía está trayendo; si no se limpia, un cliente atrasado produce un eco del búfer."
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
  polarización de micrófono) si no están desconectadas. No hay flujos de
  captura (ver «Dónde tener más cuidado»).
- **Conexión de cada pin.** `GET_PIN_SENSE` (con el disparo previo si el pin
  lo pide): `CONECTADA`, `DESCONECTADA`, `FIJA` (conectividad de función fija)
  o `NO_DETECTABLE`. En HDMI/DP solo cuenta como conectada con presencia y ELD
  válido. Los pines con detección y aviso posible quedan armados para avisar
  por respuesta no solicitada; al llegar una, el servicio vuelve a medir los
  pines de ese códec y avisa a los suscriptores si algo cambió.
- Las salidas conectadas o fijas se arman al arrancar (selección, pin,
  EAPD, amplificadores); las demás, al abrir un flujo.

### Volumen (`ruta.rs#aplicar_volumen`)
0 a 100 sobre el amplificador de la ruta con más pasos (a igualdad, el más
cercano al conversor); 100 es 0 dB y no se pasa de ahí; el resto de los
amplificadores de la ruta va a 0 dB y sin silencio. El silencio se pone en el
amplificador del pin si este puede silenciar; si no, en el del volumen. Cada
salida arranca en 50. La respuesta de `VOLUMEN` trae en el texto los dB
resultantes.

### PCM (`flujo.rs`)
- Frecuencias de 8 a 192 kHz (las de la tabla de formatos del servicio), 8, 16,
  20, 24 o 32 bits (20, 24 y 32 viajan en 4 bytes, justificados a la
  izquierda), de 1 a 16 canales, comprobados contra lo que declara el
  conversor (y el ELD en HDMI/DP).
- Cada flujo es un descriptor de salida con su propia memoria DMA: una página
  de BDL y un anillo de cuatro fragmentos (de unos 8 KiB, múltiplos de 128 y
  de un cuadro), con interrupción por fragmento. Antes de empezar se
  comprueba por lectura que el conversor guardó el número de flujo y el
  formato.
- `ESCRIBIR` acepta cuantos cuadros enteros quepan (y dice cuántos); el DMA
  arranca solo al juntar dos fragmentos, o con `VACIAR`, que además marca el
  fin: `TERMINADO` cuando todo lo aceptado ya sonó. `POSICION` da bytes
  reproducidos, aceptados y vacíos del búfer. El servicio mira la posición de
  los flujos corriendo cada 10 ms y en cada interrupción.
- **Si el DMA no avanza en 150 ms** el flujo se detiene y la siguiente
  petición devuelve la causa completa (registros del descriptor y del
  conversor, ELD, sensor del pin).
- Un conversor lo usa una salida a la vez (`Ocupado` si otra lo tiene).

### Audio HDMI/DP (`hdmi.rs`)
Por pin HDMI/DP: presencia y ELD válido (sensor del pin), ELD completo
(monitor, fabricante, descriptores de audio, altavoces) y, al abrir un flujo,
infoframe de audio (CEA-861, suma de comprobación y asignación de canales
`CA`), cuenta de canales en el conversor y ranuras en el pin; se aceptan 1, 2,
6 y 8 canales.

**El video está pausado ([D-050](../decisiones/D-050.md)) y la pantalla la dejó
puesta el firmware.** Si el audio HDMI/DP no puede sonar sin el manejador de
video, el servicio lo detecta y lo dice completo, de dos maneras:
- Sin presencia o sin ELD válido la salida figura `utilizable = 0` y su aviso
  trae el valor crudo del sensor y la explicación; `ABRIR` devuelve
  `NoSoportado` con ese texto.
- Con presencia y ELD, si el flujo se abre pero el DMA no avanza, el error
  `NoSoportado` trae los registros y la explicación.
Lo que esto significa en la máquina real todavía no se ha medido
([I-029](../investigacion/externa/I-029.md)).

### Energía (`reposo.rs`, `controlador.rs#retomar`, `flujo.rs#reprogramar`)
El servicio se suscribe a los eventos de energía con
`biblioteca::energia::oyente("sonido")` al arrancar (`main.rs` llama antes a
`energia::iniciar_desde`; en el [anfitrion](anfitrion.md) lo hace el
anfitrión una vez y cada servicio su oyente). El oyente se observa en el
puerto del servicio con la clave `CLAVE_ENERGIA` (0; las de los controladores
son 1..=15 y las de las conexiones empiezan en 16). Sin recurso de energía el
servicio corre igual, lo dice en su informe y en la consola, y no se
suscribe (`suscrito` = 0).
- **`SUSPENDIENDO`**: detiene los flujos que corren (`RUN` = 0, cada uno queda
  pausado con lo que le falta por sonar), deja de tocar los controladores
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
    volumen y el silencio de cada salida) y, por cada flujo abierto, el
    conversor (potencia, formato, número de flujo y canal, digital, audio
    HDMI/DP) comprobando que lo escrito quedó. Cada flujo se vuelve a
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
| `ABRIR` (2) | `id` salida, `frecuencia`, `bits`, `canales` | `valor` flujo, `a` bytes del búfer, `b` bytes por fragmento |
| `ESCRIBIR` (3) | `id` flujo + muestras | `valor` bytes aceptados, `total` libres |
| `VOLUMEN` (4) | `id` salida, `valor` 0..=100 | `valor` aplicado; texto con los dB |
| `SILENCIO` (5) | `id` salida, `valor` 0 o 1 | — |
| `POSICION` (6) | `id` flujo | `a` reproducidos, `b` aceptados, `c` vacíos, `valor` estado, `total` libres |
| `VACIAR` (7) | `id` flujo | igual que `POSICION`; arranca el flujo y lo marca para terminar |
| `CERRAR` (8) | `id` flujo | — |
| `INFORME` (9) | `valor` = byte desde el que seguir | trozo de hasta 12 KiB; `total` = largo del informe |
| `SUSCRIBIR` (10) | una manija de canal | —; un `EventoSalida` por cambio de conexión |
| `CONECTAR` (11) | una manija de canal | —; otra conexión |
| `ENERGIA` (12) | — | 40 bytes de `biblioteca::energia::InformeEnergia` tras la cabecera (`suscrito`, suspensiones, reanudaciones, retomados, fallidos) |

Errores del servicio: `NoEncontrado` (salida o flujo), `Ocupado` (salida o
conversor en uso), `NoSoportado` (formato, o HDMI/DP sin lo que necesita),
`SinRecursos` (no quedan flujos de salida), `Ocupado` también entre
`SUSPENDIENDO` y `REANUDADO` (pedir de nuevo), `SinDerechos` (flujo de otra
conexión), `Hardware` (el aparato no respondió o no guardó lo escrito), todos
con el texto completo. Un flujo queda ligado a la conexión que lo abrió: al
cerrarse, se cierran sus flujos.

El **informe** (`informe.rs`) lista controladores (GCAP, interrupción
usada, verbos enviados y sin respuesta, notas del arranque), códecs, una línea
por widget (con la conexión de cada pin y su sensor), salidas con su ruta,
ELD, avisos, entradas, flujos abiertos, el registro de energía y cada `FALLO`.

### Cliente (`sonido::Cliente`)
`salidas`, `informe`, `volumen`, `silencio`, `abrir` → `Flujo` (con
`escribir`, `escribir_todo`, `posicion`, `vaciar`, `cerrar`; al soltarlo se
cierra), `suscribir` → `Suscripcion`, `conectar`, `energia`, `en_canal`; `tono` genera un
tono senoidal en el formato pedido.

## Se toca libremente
- Los textos, los nombres de pines, el tamaño y la cantidad de fragmentos
  (`flujo.rs`), el volumen inicial, los plazos de espera y los 10 ms de
  vigilancia de flujos.
- `MAX_TEXTO_RESPUESTA` y `MAX_BYTES_ESCRITURA` (caben en un mensaje de canal).

## No tocar sin revisar
- `controlador.rs#reiniciar`: el orden del reinicio.
- `flujo.rs#actualizar`: posición, guarda, limpieza y atasco.
- `ruta.rs#aplicar_volumen`: el tope de 0 dB.
- `memoria_dma.rs#vaciar_cache`: la coherencia de la caché con el DMA.
- Las disposiciones de `Peticion`, `Respuesta`, `Salida` y `EventoSalida`
  (tamaños comprobados al compilar): las comparten el servicio y sus
  clientes.

## Dónde tener más cuidado
- **No está probado en la máquina real.** Nada de esto ha corrido todavía
  contra los dos controladores de César; la sección de pruebas de `inicio`
  muestra todo lo que el servicio ve y cualquier fallo se muestra completo
  (D-035). En especial: el sensor y el ELD del códec HDMI/DP sin manejador de
  video, y si `SDnLPIB` es una posición fiable en ambos controladores.
- **Volumen.** Un tono de prueba es de −18 dBFS con el volumen a la mitad del
  recorrido hasta 0 dB; aun así sale por audífonos y altavoces reales.
- **Un solo hilo.** Un verbo lento (hasta 5 ms sin respuesta) frena a los
  demás clientes y a las interrupciones mientras dura.
- **Cuatro fragmentos de unos 8 KiB** son unos 170 ms a 48 kHz estéreo de 16
  bits: es la latencia máxima y lo que aguanta un cliente atrasado antes de
  que suene silencio.
- **Sin captura.** Las rutas de entrada se arman y su conexión se mide, pero
  no hay flujos de entrada: el encargo pedía flujos de salida.
- **Los códecs no se vuelven a recorrer** si `STATESTS` cambia (se anota).
- **La reanudación no está probada en la máquina real.** Que el firmware
  deje el HDA reiniciado o intacto tras S3 o S4 y que cada códec conserve o
  pierda su estado se verá al dormir de verdad; hasta entonces `retomar` y
  `reponer_flujos` son lo más cerca de lo que dice la especificación. El
  núcleo conserva los bits de mando PCI que él fijó (memoria, bus maestro):
  si tras restaurar el aparato tiene la decodificación de memoria apagada el
  servicio lo ve como `GCTL` = `0xffffffff` y lo dice, no puede encenderla.
- **Los flujos sobreviven al reinicio con un hueco de sonido**: lo sonado
  durante la pausa se pierde (el DMA estuvo parado) y la posición se
  realinea; un flujo cuyo conversor no guarda lo escrito queda con avería.
- **`CLAVE_ENERGIA` (0)** no puede coincidir con la de un controlador
  (`1 + índice`) ni con la de una conexión (desde 16).
- **El audio por HDMI/DP depende del manejador de video** (D-050); hasta que
  exista, lo normal es verlo no utilizable o atascado, con su explicación.
- **El administrador reparte por grupo de aislamiento.** Las dos funciones de
  audio de la gráfica pueden estar en el mismo grupo que ella; el servicio las
  pide por una sola conexión, como exige el administrador. Si el grupo lo
  comparte con aparatos de otro manejador, el servicio corre en el
  [anfitrion](anfitrion.md) con él (un proceso, un dueño).

## Pruebas
Sección «sonido (HD Audio)» de `inicio` (declaración [inicio](inicio.md)),
después de la de aparatos: lanza `sonido.elf` con una conexión al
administrador y su canal; pide el informe y lo muestra completo (controladores,
códecs, widgets y pines con su conexión); exige al menos un controlador y
ningún `FALLO` del arranque; lista las salidas con su conexión y aviso; fija
«Suscrito a los eventos de energía» (`ENERGIA`: `suscrito` = 1 y ningún fallo al
reanudar; solo lee el informe, no reproduce nada); fija
volumen y silencio en la primera salida conectada; y en cada salida conectada
(y en cada HDMI/DP, aunque no esté conectada) abre un flujo de 48 kHz, 16 bits,
estéreo, escribe un segundo de 440 Hz, lo vacía, comprueba bytes aceptados y
reproducidos, que dure al menos 900 ms y que el búfer no se vacíe, y lo cierra.
Una salida HDMI/DP que el servicio declara no utilizable (o atascada) se
muestra como «no soportado» con la explicación completa.

Prueba en la máquina real de César (2026-12-20): el resumen fue 239 pruebas,
238 bien, 0 con fallo y 1 no soportada, la de esta pieza: el tono de 1 s en
«multimedia0: HDMI (pin 0x03)» no se pudo dar porque el sensor del pin 0x03
dice ELD válido (0x7fffffff) pero la lectura del ELD no trajo ningún dato
(`NoSoportado`). La pieza queda pausada ([D-051](../decisiones/D-051.md)).
