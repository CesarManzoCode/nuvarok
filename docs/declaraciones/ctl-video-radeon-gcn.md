---
id: ctl-video-radeon-gcn
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/radeon-gcn
depende_de: [biblioteca, controlador, pantalla, video, video-atom]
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
[I-088](../investigacion/externa/I-088.md). Escrito y sin compilar ni probar en hardware.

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
| `ih`, `energia` | interrupciones y sensores |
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
  abrir y sus conectores conservan el número.
- Temperatura en todos y ventilador donde hay tacómetro o PWM legible.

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

- **Video comprimido**: ni UVD (decodificar) ni VCE (codificar).
- **Energía**: el SMC no gobierna relojes ni voltajes (no se arman sus tablas y en SI y
  CI no se arranca); quedan los del BIOS, sin perfiles ni control del ventilador, y sin
  ahorro de energía del bloque gráfico. No se reprograma el reloj del bloque de pantalla:
  un modo que lo pase se rechaza.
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
copia con el motor comprobando cada palabra, y una escritura desde el espacio de un
programa por cada cola. Nada se ha ejecutado.
