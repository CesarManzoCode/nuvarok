---
id: ctl-video-radeon-gcn
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/radeon-gcn
depende_de: [biblioteca, controlador, pantalla, video, video-atom, video-flujo]
decisiones: [D-011, D-029, D-031, D-035]
errores: []
zonas_protegidas:
  - ruta: usuario/controladores/video/radeon-gcn/src/memoria.rs#Gmc
    huella: ""
    motivo: "Aparta lo que muestra el firmware antes de reservar nada: un tramo mal apartado pisa la imagen a la vista."
  - ruta: usuario/controladores/video/radeon-gcn/src/controlador_video.rs#iniciar
    huella: ""
    motivo: "Arranca sin apagar ni cambiar lo que se ve."
---

# ctl-video-radeon-gcn

Módulo de las gráficas AMD de GCN 1 a 4: Southern Islands (Tahiti, Pitcairn, Verde,
Oland, Hainan), Sea Islands (Bonaire, Hawaii, Kaveri, Kabini, Mullins), Volcanic Islands
(Topaz, Tonga, Fiji, Carrizo, Stoney), Polaris 10/11/12 y Vega M. Investigación:
[I-088](../investigacion/externa/I-088.md) y, para video comprimido y energía,
[I-130](../investigacion/externa/I-130.md). Escrito y sin compilar ni probar en hardware.

## Qué hace y qué promete

| Archivo | Parte |
|---|---|
| `chip`, `reg`, `mmio`, `microcodigo` | los chips, sus registros y los archivos de firmware |
| `bios`, `tablas`, `ordenes` | el BIOS de video ([video-atom](video-atom.md)), sus tablas y sus órdenes |
| `memoria` | memoria de video, GART y controlador de memoria (GMC 6 a 8) |
| `salidas`, `modo`, `planos`, `pll` | conectores, DisplayPort, tuberías, imagen, puntero y gama (DCE 6 a 11.2) |
| `color`, `eleccion` | cómo van los píxeles por el cable y con qué color se puede cada modo |
| `ancho` | ancho de banda de la pantalla y marcas de agua |
| `concentrador` | varios monitores por un DisplayPort (MST) |
| `audio` | paquetes de información y sonido por HDMI y DisplayPort |
| `pantallas` | qué muestra cada salida y cómo pasa de un estado a otro |
| `ih` | interrupciones |
| `energia` | sensores, relojes, voltajes, reparto del SMU y del SMC, ventilador, PCIe y compuertas de reloj |
| `video` | decodificación (UVD) y codificación (VCE y UVD) |
| `fabrica`, `fabrica_datos` | valores de fábrica, mosaico, reparto del rasterizado y estado limpio |
| `motores`, `copias`, `gfx`, `computo` | las colas: copias, gráfica (RLC y CP) y cómputo (MEC) |
| `anillo`, `pm4` | los anillos y qué paquetes puede mandar un programa |
| `dibujo` | triángulos con sombreadores de GCN, para el servicio y los programas |
| `reinicio` | reinicio de la gráfica entera |
| `smu` | la carga de microcódigo por el SMU en Volcanic Islands y Polaris |
| `clientes` | los espacios de los programas y sus trabajos |
| `controlador_video` | lo que ve el servicio |

### Arranque y pantalla
- Al arrancar lee lo que dejó el firmware (tiempos, imagen, codificador, transmisor) y
  no lo cambia. Si la gráfica no está en marcha (una segunda tarjeta) la arranca con
  `ASIC_Init`.
- Un cambio entra entero o se vuelve a lo anterior. La salida que dejó el firmware se
  enciende de nuevo antes de repartir PLL, porque no se sabe cuál usa.
- Modos declarados por el monitor o el del firmware, progresivos y entrelazados:
  DisplayPort y eDP (entrenamiento de la biblioteca
  [video-pantalla](video-pantalla.md)), HDMI, DVI de uno o dos enlaces, VGA y LVDS.
- Color: 8 o 10 bits, RGB o YCbCr 4:4:4 y 4:2:2, 4:2:0 solo por HDMI en Polaris y Vega M;
  BT.601, 709 y 2020; HDR (PQ y HLG) con sus metadatos. Con cero bits y codificación
  automática se elige lo mejor que quepa; lo pedido expresamente se cumple o se rechaza.
- HDMI hasta 340 MHz, y hasta 600 MHz con aleatorización (SCDC) en Polaris y Vega M.
- Sonido por HDMI y por DisplayPort, de una salida a la vez.
- MST (`Capacidades::mst`): cada puerto con monitor es un conector (`rama`). El enlace se
  entrena una vez, cada monitor usa un codificador digital y una tubería y se reparten las
  63 ranuras; lo que no cabe se rechaza. El conector del concentrador figura desconectado.
  Si el firmware tenía encendido un monitor por el concentrador, se apaga la primera vez
  que se piden los conectores, para ponerlo en varios flujos; al devolver las pantallas
  como estaban, vuelve. Los avisos del concentrador se miran una vez por segundo.
- El ancho de banda sale de los canales de memoria y los relojes del arranque; la tubería
  que no cabe holgada pide con urgencia desde una línea antes.
- Plano principal (XRGB8888 y XRGB2101010), puntero, gama, frecuencia variable en
  DisplayPort (DCE 8 en adelante), brillo del panel.
- Interrupciones de blanqueo y enchufe por MSI o línea; sin ellas sondea.

### Colas y dibujo
- Copias y rellenos en todas: DMA en Southern Islands (sin firmware) y SDMA desde Sea
  Islands.
- Cola gráfica en todas: RLC y CP (PFP, ME, CE) con `amdgpu/<chip>_{rlc,pfp,me,ce}.bin`
  (en Polaris se prefieren los `_2`). Antes se ponen los valores de fábrica del chip, las
  tablas de mosaico, el reparto del rasterizado entre los bloques presentes y el estado
  limpio (`CLEAR_STATE`).
- Cola de cómputo: el segundo anillo en Southern Islands; desde Sea Islands, una cola del
  MEC (`amdgpu/<chip>_mec.bin`, y `_mec2` donde lo pide).
- En Volcanic Islands y Polaris el microcódigo de las colas lo carga el SMU, al que antes
  se le arranca su firmware (`amdgpu/<chip>_smc*.bin`); sin él no hay colas y se dice.
- Dibujo: triángulos indexados con profundidad, recorte, mezcla y textura, con
  sombreadores incluidos en binario para GCN 1 y 2 y para GCN 3 y 4 (su fuente va al
  lado) o con los del programa. Con él `operar` mezcla, escala y convierte.
- Una cola que deja de avanzar se reinicia sola y los trabajos que tenía fallan. Si no
  vuelve, en las tarjetas se reinicia el chip entero por el espacio de configuración y se
  levanta todo otra vez, con las pantallas; la memoria de video se pierde y se avisa.

### Energía
- Suspender y reanudar: apaga salidas y motores, guarda la tabla del GART, vuelve a
  arrancar la gráfica si perdió la energía y lo dice. Los concentradores se vuelven a
  abrir y sus conectores conservan el número. El reinicio de toda la gráfica hace lo
  mismo: repone la memoria de UVD y VCE, las compuertas, el perfil pedido y el
  ventilador al chip.
- Temperatura en todos y ventilador donde hay tacómetro o PWM legible.

## Video comprimido

| Chip | Decodifica | Codifica |
|---|---|---|
| Tahiti, Pitcairn, Verde | MPEG-2, MPEG-4, VC-1, H.264 hasta 2048×1152 | H.264 hasta 2048×1152 |
| Oland | lo mismo | nada |
| Hainan, Topaz | nada | nada |
| Bonaire, Hawaii, Kaveri, Kabini, Mullins | lo mismo que Tahiti | H.264 hasta 2048×1152 |
| Tonga | esas cuatro hasta 4096×4096 | H.264 hasta 4096×2304 |
| Fiji, Carrizo | además H.265 de 8 bits | H.264 hasta 4096×2304 |
| Stoney | además H.265 de 10 bits | H.264 hasta 4096×2304 |
| Polaris, Vega M | además H.265 de 10 bits | H.264 y H.265 (8 bits) hasta 4096×4096 |

- Archivos: `amdgpu/<chip>_uvd.bin`, `amdgpu/<chip>_vce.bin` y en Southern Islands
  `amdgpu/vce_1_0_0.bin`. Sin ellos `abrir_codec` falla y dice cuál.
- El motor se carga y arranca con la primera sesión y se apaga con la última. Cada cuadro
  se entrega y se espera dentro del pedido: el número de trabajo (bit 63 puesto) vuelve ya
  terminado, y lo codificado se toma una vez.
- Un motor que no responde se reinicia; sus sesiones siguen desde un cuadro clave. Igual
  tras suspender, con la memoria de los procesadores guardada y repuesta.
- Decodifica hacia búferes NV12 o P010 cuya altura llegue al múltiplo de 16 del cuadro.
- Codifica desde NV12, sin escalar: la zona mide lo que el códec, empieza en una columna
  múltiplo de 256 y una fila par, y el búfer tiene filas hasta el múltiplo de 16.
- H.264 sale en perfil base; H.265, principal; 30 cuadros por segundo para el control de
  tasa; cuadros clave y P con una referencia.

## Energía

- **De fábrica** no se cambia ningún voltaje ni se toca el ventilador: relojes y voltajes
  se gobiernan desde que se pide un perfil.
- **Relojes**: en Carrizo y Stoney reparte su SMU, en Kaveri, Kabini y Mullins su SMC
  (`energia/dpm_kv.rs`) y en las tarjetas su SMC con las tablas que se arman aquí: Southern
  Islands en `energia/si/`, Bonaire y Hawaii en `energia/ci/`, y Topaz, Tonga, Fiji y
  Polaris 10, 11 y 12 en `energia/vi/`. El perfil le pone los niveles. El reparto se enciende al pedir el primer
  perfil; si no se puede, se apaga lo encendido, se dice por qué y no se reintenta.
  La memoria va a su reloj más alto salvo en ahorro. Sin la tabla de registros de memoria
  del BIOS, su reloj no se toca y se dice.
- **Kaveri, Kabini y Mullins**: con el perfil, su SMC reparte además los relojes de UVD y
  VCE por los niveles de PowerPlay (con desvío del divisor donde el BIOS lo declara) y, si
  `IntegratedSystemInfo` lo permite y la placa no es ASRock, los estados del puente norte
  (en Kaveri sin bajar al más lento, por las pantallas). Sin esas tablas, queda el reparto
  del motor y se avisa.
- **Southern y Sea Islands con tarjeta**: ningún nivel pasa de la tabla PowerPlay ni baja
  del voltaje de arranque (los relojes de video se ponen aparte y están probados a ese
  voltaje). Si el firmware del SMC no está o el reparto no arranca, el motor va por las
  órdenes del BIOS (`SetEngineClock`, `SetVoltage`) con los niveles de PowerPlay; ahí la
  memoria no se cambia, el voltaje solo se cambia donde se puede releer (Sea Islands),
  nunca por encima del máximo de la tabla, antes que el reloj al subir y después al bajar,
  y cada cambio se relee: si no quedó lo pedido se deshace y no se vuelve a subir.
- **Topaz y Tonga**: la memoria se reparte por su PLL, con los ajustes de su controlador
  para cada reloj; en las Tonga que lo declaran, VDDGFX va como riel aparte, con el
  desfase respecto a VDDC que da la tabla. Topaz usa las tablas de Sea Islands (PowerPlay
  de PPLib) sin bloques de video.
- **Topes de la placa** (Topaz, Tonga, Fiji, Polaris, Bonaire y Hawaii): los vatios, los amperios y las
  temperaturas de la tabla PowerTune de esa tarjeta se programan en el SMC, y los voltajes
  son los de su tabla (los identificadores de fuga, los que dé su BIOS).
- **Límite de temperatura** de la tabla (90 °C si no lo da): frena el reloj hasta enfriar
  10 °C (sin tocar el voltaje si no se pidió perfil).
- **Ventilador** de tarjeta con curva en PowerPlay: lo lleva el chip. Con el perfil de
  rendimiento, desde la temperatura media manda la curva, con su histéresis, y con el
  límite de temperatura al máximo. Mientras está tomado lo vigila un hilo propio
  (`energia/guardia.rs`): sin atención durante 3 s (servicio sin suscriptores, detenido o
  colgado) vuelve al chip. También vuelve al soltar el controlador, al suspender, al
  reiniciar, ante un fallo de relojes o de lectura de la temperatura y al morir el
  programa por un pánico (`panico::al_morir`).
- **Ventilador fijado** (ciclo o curva del usuario): solo tarjetas cuyo PowerPlay declara
  que lo mueve el sensor del chip y que al abrir no estaba ya en ciclo fijo; más de 100 % o
  una curva desordenada se rechazan. Manda sobre la del perfil. En el crítico de PowerPlay
  (90 °C si no lo da) se suelta y se olvida, con aviso. Tiene la guardia de arriba; al
  dormir se olvida y lo vuelve a poner el servicio. Fuentes: [I-133](../investigacion/externa/I-133.md).
- **Límite de consumo** (`energia/mando.rs`; Bonaire, Hawaii, Topaz, Tonga, Fiji y Polaris
  salvo 699f:cf): de 1 W al de fábrica de su tabla; subirlo sobre el de fábrica se rechaza.
  Lo aplica el SMC, así que pedirlo enciende el reparto.
- **Topes de reloj** (solo donde reparte el SMC o el SMU): lo que no deje ningún nivel
  dentro, o salga del rango del BIOS, se rechaza. En Southern Islands el mínimo del motor
  solo puede ser el más bajo o el más alto; la memoria tiene dos estados. El calor manda
  sobre los topes; al dormir se olvidan y tras un reinicio interno se vuelven a poner.
- **PCIe**: ahorro lo lleva a la generación 1, rendimiento a la mayor, automático a la de
  arranque. En Southern Islands ahorro además lo estrecha a las líneas del estado de
  batería de PowerPlay, si trae uno.
- **Sueño del enlace (ASPM)** en tarjetas Southern y Sea Islands, Polaris y Vega M
  (`energia/aspm.rs`): solo si el firmware de la máquina habilitó L0s o L1 en la
  capacidad PCIe de la tarjeta, y solo desde que se pide un perfil; ahorro y automático
  la dejan dormir, rendimiento la mantiene despierta.
- **Compuertas de reloj**: controlador de memoria (tarjetas), HDP y motores de copia; no
  en Topaz ni Vega M. UVD y VCE ponen las suyas.
- **Compuertas de dibujo** en Southern y Sea Islands: el grano medio (MGCG) y el sueño de
  la memoria del procesador de órdenes, como de fábrica en Linux, desde que se pide
  ahorro o automático; rendimiento lo quita. Se cambia con el RLC parado un instante y
  solo sin trabajo en marcha (si lo hay, al quedar libre).

## Órdenes de los programas
`Capacidades::arquitectura` es `gfx6`, `gfx7` o `gfx8`.

- **Copias**: nada, copiar, escribir y rellenar en memoria (formato de DMA en `gfx6`, de
  SDMA después).
- **Gráficos y cómputo**: solo paquetes PM4 de tipo 3 que dibujan, despachan, esperan y
  escriben en memoria, registros de contexto y de sombreadores, y tipo de primitiva, de
  índice y número de instancias. No se admiten órdenes indirectas, cargas de registros,
  `CLEAR_STATE`, `CP_DMA`/`DMA_DATA` ni `COPY_DATA`.
- Cada trabajo parte del estado limpio y pone lo que necesite distinto.
- Las órdenes se copian a una zona que el programa no puede escribir y se revisan ahí.

## Se toca libremente
Los mensajes, las pruebas de `probar` y la tabla de identificadores PCI (`main.rs`),
con su fuente.

## No tocar sin revisar
- `memoria::Gmc::abrir`: la memoria a la vista se aparta antes de la tabla del GART.
- `controlador_video::iniciar`: nada que se vea cambia al arrancar.

## Dónde tener más cuidado
- Registros, bits y parámetros de órdenes salen de [I-088](../investigacion/externa/I-088.md);
  no se agrega ninguno sin cotejarlo.
- El mismo registro cambia de lugar entre DCE 6/8 y DCE 10/11: `modo::base_crtc`,
  `modo::base_dig`.
- Las órdenes del BIOS cambian de forma con su revisión; una desconocida falla.

## Lo que falta
Cada punto contesta `NoSoportado` (o no se anuncia en `Capacidades`).

- **Video comprimido**: MJPEG, VP9 y H.264 SVC no se anuncian. H.264 entrelazado solo se
  decodifica; no se codifica con cuadros B, varias referencias, escala ni desde P010, y la
  tasa supone 30 cuadros por segundo. Ningún trabajo de video es asíncrono y no se
  espera solo a lo que un programa tenga en las colas sobre los mismos búferes.
- **Energía**:
  - No se arman las tablas del SMC de Vega M: queda a los relojes de arranque, y `fijar_perfil` de ahorro o rendimiento contesta `NoSoportado`.
  - Southern Islands: sin contención de potencia, CAC ni DTE (la placa queda protegida por
    los relojes de su tabla y el freno térmico), sin ULV, sin rampa del SQ, sin recorte de
    fases del regulador, sin espectro ensanchado ni cambio del enlace por el SMC; el SMC no
    ve el intervalo vertical de cada pantalla, así que cambiar de perfil puede parpadear.
  - Bonaire y Hawaii con tarjeta: sin ULV ni cambio del enlace por el SMC.
  - Topaz, Tonga, Fiji y Polaris: sin AVFS, estirador de reloj, ULV, sueño profundo ni
    cambio del enlace por el SMC; Tonga además sin el estado de ahorro de la memoria al
    pintar (stutter). Con varios monitores el cambio del reloj de memoria puede
    parpadear.
  - Kaveri, Kabini y Mullins: sin sueño profundo ni niveles de SAMU y ACP; el puente
    norte no sigue el número de pantallas ni el uso de video (la memoria se mira solo al
    abrir) y no hay estado propio de batería.
  - Compuertas: Volcanic Islands sin las de dibujo; sin grano grueso (CGCG, que Linux no
    enciende en estos chips) ni corte de energía de bloques.
  - Enlace PCIe: sin CLKREQ (el corte del reloj de referencia) ni los subestados de L1;
    Tonga, Fiji y Topaz sin programar ASPM; la anchura solo se cambia en Southern Islands.
  - En Southern Islands y en las integradas los topes de potencia y corriente se informan y
    no se programan, y `limite_potencia` contesta `NoSoportado`; lo mismo en Vega M, en
    Polaris sin topes (699f:cf) y donde no hay reparto. No se sube el consumo sobre el de
    fábrica.
  - Topes de reloj sin reparto del SMC (órdenes del BIOS o sin tablas) y de la memoria en
    las integradas; ventilador fijado en las integradas y donde PowerPlay declara otro
    controlador.
  - Compuertas de reloj de gráficos y cómputo, y compuertas de energía de los bloques;
    anchura del enlace PCIe y ASPM.
  - No se reprograma el reloj del bloque de pantalla: un modo que lo pase se rechaza.
- **Ventilador tras una caída**: si el programa muere por una excepción de memoria (sin
  pánico) con la curva tomada, nadie lo devuelve; al volver a abrir se avisa que está en
  ciclo fijo y se deja así.
- **Planos superpuestos** (`superpuestos: 0`): de la capa `OVL` de cada tubería no hay
  ninguna secuencia publicada, y la tubería extra de Carrizo y Stoney va debajo del plano
  principal, no encima como pide la familia. El servicio compone.
- **DSC**: el bloque de pantalla de estos chips no comprime; un modo que solo entre
  comprimido se rechaza.
- **Pantalla**: escala y giro, matriz de color, 12 bits, 4096 entradas de gama, 4:2:0 por
  DisplayPort, espectro ensanchado.
- **A través de un concentrador**: I²C del monitor, frecuencia variable, colorimetría por
  VSC y cambiar el brillo.
- **Reinicio**: las gráficas integradas no tienen reinicio de chip entero; una cola que no
  vuelve sola queda fuera hasta reiniciar el equipo.

## Pruebas
Las de `probar` en el aparato: BIOS, avance de cada tubería, temperatura, relleno y
copia con el motor comprobando cada palabra, una escritura desde el espacio de un
programa por cada cola, y el arranque de UVD y VCE. Nada se ha ejecutado.
