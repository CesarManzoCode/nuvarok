---
id: video
tipo: declaracion
capa: pieza
codigo: usuario/video/src/lib.rs, usuario/video/src/main.rs, usuario/video/src/servicio.rs, usuario/video/src/servicio/, usuario/video/src/protocolo.rs, usuario/video/src/protocolo/, usuario/video/src/cliente.rs, usuario/video/src/cliente/, usuario/video/src/codec.rs
depende_de: [comun, biblioteca, acpi, administrador, controlador, catalogo, pantalla, aparatos, consola, llamadas, sonido]
decisiones: [D-011, D-012, D-017, D-021, D-029, D-031, D-035, D-052]
errores: [E-193, E-201, E-272, E-288, E-458, E-476, E-479]
zonas_protegidas:
  - ruta: usuario/video/src/servicio/salida.rs#liberar_pantalla
    huella: ""
    motivo: "El orden en que se devuelve la pantalla (hardware, PantallaCambiar, manija): otro orden deja la consola del núcleo dibujando donde no se ve."
---

# video

El servicio de las gráficas (`usuario/video`) y su protocolo con el escritorio y los
programas. No conoce ninguna gráfica: cada una es un módulo de la familia `video`
([controlador](controlador.md)), y lo que sirve a varias está en la biblioteca
[pantalla](pantalla.md). Módulos: [ctl-video-amdgpu](ctl-video-amdgpu.md),
[ctl-video-nvidia-clasica](ctl-video-nvidia-clasica.md),
[ctl-video-nvidia-gsp](ctl-video-nvidia-gsp.md),
[ctl-video-intel-gen4](ctl-video-intel-gen4.md),
[ctl-video-intel-gen9](ctl-video-intel-gen9.md),
[ctl-video-intel-xe](ctl-video-intel-xe.md).
Investigación: [I-048](../investigacion/propia/I-048.md),
[I-073](../investigacion/externa/I-073.md),
[I-085](../investigacion/externa/I-085.md).

## Qué hace y qué promete

### Mensaje inicial (`lib.rs`)
`papel::CANAL` `video` (servicio), `aparatos` (conexión con el administrador) y
`catalogo` (conexión con el [catálogo](catalogo.md)); `papel::RECURSO` `pantalla`
(`PantallaObtener`, `PantallaCambiar`), `memoria-fisica` (la sombra del BIOS; se le da
una copia a cada módulo en `Contexto::recursos`), `puertos-video` (los puertos de E/S; al
módulo de una gráfica VGA, clase 03 subclase 00, le llega una copia como `puertos`), `acpi-video` (el ACPI,
para la alimentación de la que no se usa) y `energia`; `papel::PROGRAMA`
`gpu-*.bin` (microcódigo de la Cezanne). Corre como programa propio o en el
[anfitrion](anfitrion.md) si la gráfica comparte grupo de aislamiento con otro
manejador; en la máquina de César la gráfica está sola en el suyo.

### Las gráficas (`servicio/graficas.rs`)
- Por cada aparato al que el catálogo le da un módulo de la familia, se carga y se
  arranca en un hilo aparte. Se esperan 10 s como mucho antes de atender.
- La **principal** es la que ya muestra algo; si ninguna, la que tiene un monitor. La que no
  tiene ni lo uno ni lo otro no lo es: queda en marcha y se sigue con la pantalla del firmware,
  hasta que se le conecte un monitor y nadie use la pantalla. Un cliente
  elige otra con `PRINCIPAL` mientras nadie tenga la pantalla ni superficies. Las demás
  quedan en marcha y se usan por su número (ver «Varias pantallas y gráficas»).
- Las que no son PCI (USB, virtio, VMBus) las da el gestor común de
  [controlador](controlador.md), con los buses que él sepa entregar; no reciben recursos.
- **Sin ninguna, la pantalla del firmware** (`servicio/heredada.rs`): un conector, un
  modo, superficies en memoria del sistema; mostrar es copiar, y no hay 2D, cursor,
  plano ni gama. Si después queda lista una gráfica, se pasa a ella cuando nadie
  sea dueño de la pantalla ni tenga superficies.
- Si la principal se retira, deja de contestar o no vuelve de dormir, se suelta con
  todo lo suyo, se sigue con otra o con la del firmware, se avisa `RECUPERADO`
  (`a` = 1) y se vuelve a pedir cada 2 s, 5 veces. Los clientes toman la pantalla de nuevo.
- El firmware `amdgpu/green_sardine_*.bin` sale de los `gpu-*.bin` del mensaje inicial y
  todo lo demás del catálogo: el paquete grande está en el USB y esperarlo retrasaría la
  primera imagen.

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
- Al soltar (`SOLTAR` o al cerrarse la conexión): audio apagado,
  `ControladorVideo::restaurar` (quita cursor y plano), `PantallaCambiar(0)` y la manija.
- El audio de la salida se apaga antes de cambiar de modo o de salida y se
  enciende después; una superficie no se libera mientras la pantalla pueda
  seguir leyéndola (`terminar_cambio`).

### Avisos y motores
Los avisos de cada gráfica llegan al puerto del servicio y los atiende su módulo, que
contesta con `Suceso`s: conectores, vsync, recuperado o un texto. Si el aviso de blanqueo
no llega en 200 ms, se sondea cada cuadro. Cada medio segundo se miran los conectores y
se llama a `vigilar`, donde el módulo busca motores colgados. Una valla o un trabajo
perdido por un cuelgue falla: no se da por hecho.

### Protocolo (`protocolo.rs`)
Conectores, EDID, modos, estado, dueño, modo, superficies en memoria de video o
del sistema (la conexión recibe una rebanada de la memoria), mostrar en vsync,
segundo plano, cursor, gama, vsync, apagar, eventos (conexión, vsync,
recuperado), las cinco operaciones 2D con sus vallas, los trabajos de clientes
(búferes, abrir y cerrar el espacio propio, mapear, órdenes en crudo, cuadros
`cuadro_red`, estado y espera), audio de la salida,
comprobaciones de cada parte, energía y conectar. `cliente.rs` es su cliente.
Lo que una conexión crea se suelta al cerrarse.

### Varias pantallas y gráficas
(`servicio/varias.rs`, `protocolo/varias.rs`, `cliente/varias.rs`; 2026-12-26, escrito, sin
compilar ni probar.)
- Una pantalla es (gráfica, conector). `GRAFICAS` y `PANTALLAS` dicen qué hay y qué sabe cada
  una; `EDID_DE` y `MODOS_DE`, lo del monitor.
- Un cambio que solo pone otra imagen en una gráfica no se comprueba aparte: lo revisa `aplicar` ([E-476](../errores/E-476.md)).
- `CAMBIAR` lleva una lista de `CambioPantalla` (señal, planos, cursor, gama, matriz, frecuencia
  variable) y entra entera o nada; `Cliente::comprobar` solo pregunta. Entra ya, en vsync, con
  aviso (`ENTRO` con la marca) o a mitad de cuadro. Entre gráficas distintas no hay un mismo
  blanqueo: van una tras otra, la principal al final, y si una falla las anteriores vuelven.
- Lo que la gráfica no anunció en `Capacidades` se rechaza antes de llegar al módulo.
- Lo puesto se guarda por pantalla y se repone tras dormir, un cuelgue o reconectar el monitor.
- El núcleo sigue una sola pantalla: la primera que se encendió en la principal. Si se apaga,
  pasa a otra encendida de la misma gráfica.
- Cada superficie es de una gráfica. `IMPORTAR` la da a otra sin copiarla, si esa sabe usar
  memoria ajena. `cliente::varias::Puente` lleva cuadros de la que dibuja a la que muestra: la
  misma memoria si la que muestra sabe mostrarla; si solo sabe leerla, la importa y la copia
  ella a la suya; y si no, la copia el procesador (2026-12-27, sin compilar ni probar).
- `BRILLO` (paneles), `MEDIDAS`, `PERFIL`, `REINICIAR` y `VSYNC_DE`. Avisos: `PANTALLAS`,
  `GRAFICAS`, `CUADRO`, `ENTRO`, `RECUPERADA`.
- `AJUSTAR_GRAFICAS` fija ventilador, límite de consumo y topes de reloj en todas las gráficas
  cuyo módulo lo admita, y devuelve lo que alguna no pudo. Se vuelve a poner al arrancar una
  gráfica, al despertar y tras un reinicio (`servicio/ajustes.rs`). Solo vale por una conexión
  **con mando**: la primera y las que salgan de ella pidiéndolo, que son `inicio` y `sistema`;
  `sistema` lo toma de las claves `grafica.*`, que piden super sudo.
- `CORRIENTE` apaga una PCI que no sea la principal y que nadie use: suelta su módulo, la deja
  en D3 y, si se puede, le quita la alimentación. Encenderla se la devuelve y la arranca de nuevo.

### Sin alimentación (`servicio/alimentacion.rs`)
(2026-12-28, escrito, sin compilar ni probar; [I-134](../investigacion/externa/I-134.md).)
- Si el puerto PCIe del que cuelga directamente tiene `_PR3`, se guarda su configuración PCI (la
  del núcleo para un reinicio propio, que incluye las demás funciones del mismo aparato) y se
  pasan a D3cold por el ACPI las funciones de debajo y después el puerto. Al encender, al revés,
  con 100 ms antes de tocar la configuración.
- El sonido de la gráfica que tenga dueño se le pide antes a `sonido` por la puerta del sonido
  (3 s de plazo) y se le devuelve al encenderla, o si el corte no sale. Si está sonando o
  grabando algo por él, no se corta.
- Se queda en D3 con alimentación, y el informe dice por qué, si debajo del puerto cuelga otro
  aparato o un puente, si otra función que no es de sonido tiene dueño, o si `sonido` no la
  suelta.
- Para dormir se le devuelve y al despertar se le vuelve a quitar. Si devolverla falla, sigue
  «apagada» y se puede pedir otra vez.
- Si el servicio muere con una sin alimentación, el siguiente, habiendo más de una gráfica, mira
  el puerto antes de tomarla y le devuelve la alimentación.

### El sonido por el cable (`servicio/puerta_sonido.rs`)
El audio HDMI/DisplayPort de las gráficas de Intel necesita a la gráfica
([intel-graficas](intel-graficas.md), [ctl-video-intel-gen4](ctl-video-intel-gen4.md) en Haswell
y Broadwell). `PUERTA_SONIDO` toma un canal aparte que solo habla
`controlador::remoto::audio_grafica`: la gráfica avisa por salida la conexión, la desconexión y
el ELD; [sonido](sonido.md) pide y suelta la corriente del audio y despierta al códec, y recibe el
reloj de pantalla. Se ofrece si alguna gráfica en marcha implementa `sonido_grafica`, o si hay más
de una gráfica y alguna trae su función de sonido; si no, `NoSoportado`. Lo pide `sistema` al
levantar y de nuevo cada vez que se avisa `GRAFICAS`, hasta que la tiene. Por la misma puerta
`video` pide que se suelte el sonido de una gráfica que va a apagar. Al dormir, la gráfica espera hasta 3 s a que el
sonido suelte antes de suspenderse; al despertar no contesta una petición de corriente hasta haber
reanudado. Si el sonido muere, se suelta lo pedido. (2026-12-28, escrito, sin compilar ni probar;
[I-134](../investigacion/externa/I-134.md).)

### La cámara detrás de la gráfica (`servicio/puerta_isp.rs`)
La cámara de algunos equipos AMD va al procesador de imagen de la gráfica
([ctl-camara-isp4](ctl-camara-isp4.md)). `PUERTA_ISP` toma un canal aparte, que solo habla
`controlador::remoto::isp`: registros de la ventana del ISP, memoria que pone quien lo usa
(por su manija) y encendido; desde él no se llega a ninguna otra cosa de la gráfica. Lo pide
solo la primera conexión o la que ella marca para `sistema`. Se ofrece si el módulo de una
gráfica en marcha implementa `con_puerta_isp`; si no, `NoSoportado`. Al cerrarse el canal o
dormir se apaga el ISP y después se suelta su memoria. (2026-12-28, escrito, sin compilar ni
probar.)

### Video comprimido (`servicio/codecs.rs`, `codec.rs`)
`CODECS` dice qué normas lee y escribe cada gráfica (H.264, HEVC, VP9, AV1). El cliente da una
memoria, la cinta, por donde van los bytes. `video::codec` es lo que usa un programa: con
`Decodificador` y `Codificador` no distingue si lo hace la gráfica o un códec por programa
(`PorPrograma`), que da él. (2026-12-26, escrito, sin compilar ni probar.)

### Energía
Al dormir termina lo pendiente, apaga el audio y suspende cada gráfica; al volver las
reanuda. Si el módulo dice `retomado`, se perdieron los espacios de los clientes y lo
que había en la memoria de video.
En los dos casos se vuelve a programar el modo fijado (o el del firmware) y se
avisa `RECUPERADO` (`a` = 1 si se perdió la memoria de video).

Los avisos de un suscriptor lento se guardan en su buzón y salen cuando hay lugar, menos el vsync, que lo repone el siguiente. ([E-288](../errores/E-288.md); 2026-12-23, escrito, sin probar en la máquina real).
### Máquinas virtuales
Un conector virtual admite cualquier modo, no solo los que lista: cuando cambia el que
prefiere (la ventana del anfitrión) se avisa como un cambio de monitor.

## Cómo se agrega una gráfica
1. Crear `usuario/controladores/video/<nombre>`, paquete `ctl-video-<nombre>`, como dice
   «Cómo se agrega un controlador» en [controlador](controlador.md). Otra AMD no lleva
   módulo nuevo: se agrega en [ctl-video-amdgpu](ctl-video-amdgpu.md).
2. En `modulo!`: `familia: Video`, sus reglas y su firmware. `iniciar` toma el aparato y
   lee lo que dejó el firmware **sin apagarlo**.
3. Implementar `ControladorVideo` (`usuario/controlador/src/familias/video.rs`): lo mínimo
   lo dice su encabezado. Lo que la gráfica no haga se deja como está: contesta
   `NoSoportado`, y `Capacidades` no lo anuncia.
4. Para el monitor, usar [pantalla](pantalla.md): el módulo solo pone `Ddc` (una
   transferencia I²C), `Aux` (una transacción) y `Transmisor` (los carriles).
5. Escribir `ctl-video-<nombre>.md`. El servicio, el protocolo y el escritorio no se tocan.

## Se toca libremente
Textos del informe, operaciones nuevas del protocolo y plazos.

## No tocar sin revisar
- `servicio/salida.rs#liberar_pantalla`: ver las zonas protegidas.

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

### Lo que falta
- El módulo por catálogo y la pantalla del firmware: escritos el 2026-12-25, sin compilar
  ni probar.
- Todo lo del 2026-12-26: sin compilar ni probar.
- **Sin alimentación** (`CORRIENTE`), lo que queda en D3 con alimentación: la gráfica detrás de
  puentes propios (AMD Navi: puerto, puente de subida, puente de bajada, gráfica), porque al
  cortar se pierde la configuración de esos puentes y el núcleo no entrega puentes ni los repone
  en un reinicio propio (pide cambiar la base); la que tiene con dueño una función que no es de
  sonido (el USB y el UCSI de las NVIDIA con USB-C); el puerto compartido; la máquina sin `_PR3`
  en el puerto. Los métodos `_DSM` de fabricante (Optimus, ATPX) no están. Sin probar qué hace el
  núcleo en un puerto con ranura en caliente o con informe de errores al caer el enlace. Lo que
  se conecte a una apagada no se ve.
- Puerta del sonido: soltar la corriente no apaga los pozos.
- Ningún programa del sistema dibuja todavía en una gráfica para mostrar en otra: `Puente` es
  para el que lo haga; el escritorio dibuja cada pantalla en la suya.
- Conmutar el panel entre dos gráficas: el panel es de la que lo tenga cableado.
- Las de USB, virtio y VMBus dependen de que el gestor común entregue ese bus; al que no sabe
  contesta que no está soportado. Sus módulos no reciben recursos.
- Brillo de monitores externos (DDC/CI): `BRILLO` solo sirve en paneles.
- Códecs por programa: ninguno. Sin una gráfica que sepa la norma, contesta que no hay.
- Un cuadro codificado que no cabe en la cinta se pierde: el trabajo se toma una vez.
- ISP de cámara: ningún módulo implementa `con_puerta_isp`, así que `PUERTA_ISP` contesta
  `NoSoportado`.
- Con la pantalla del firmware, escribir en la superficie a la vista no se ve hasta el
  siguiente `MOSTRAR`.
- Lo fijado de la energía vale igual para todas las gráficas (no se elige una), no llega a las
  de otros buses que lleva el gestor, y no hay orden que diga cómo quedó cada límite.

## Pruebas
La sección «video» de [inicio](inicio.md) ejercita el servicio por su canal y
pide a cada parte sus comprobaciones (`PROBAR`): informe sin fallos, energía,
conectores, EDID y modos, modo actual, patrón propio, cursor, plano, 1280×720 y
vuelta, cambio en vsync con su período, gama, operaciones 2D con píxeles
leídos, trabajo y triángulo de un cliente, audio, eventos y, pase lo que pase,
la consola del núcleo de vuelta.
