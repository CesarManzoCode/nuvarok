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
| `salidas`, `modo`, `planos`, `pll`, `audio` | conectores, DisplayPort, tuberías, imagen, puntero, gama y HDMI (DCE 6 a 11.2) |
| `pantallas` | qué muestra cada salida y cómo pasa de un estado a otro |
| `ih`, `energia` | interrupciones y sensores |
| `motores`, `copias`, `gfx` | las colas: la de copias y la gráfica (RLC y CP) |
| `smu` | la carga de microcódigo por el SMU en Volcanic Islands y Polaris |
| `clientes` | los espacios de los programas y sus trabajos |
| `controlador_video` | lo que ve el servicio |

- Al arrancar lee lo que dejó el firmware (tiempos, imagen, codificador, transmisor) y
  no lo cambia. Si la gráfica no está en marcha (una segunda tarjeta) la arranca con
  `ASIC_Init`.
- Un cambio entra entero o se vuelve a lo anterior. La salida que dejó el firmware se
  enciende de nuevo antes de repartir PLL, porque no se sabe cuál usa.
- Modos declarados por el monitor o el del firmware, a 8 bits RGB: DisplayPort y eDP
  (entrenamiento de la biblioteca [video-pantalla](video-pantalla.md)), HDMI hasta 340 MHz,
  DVI de uno o dos enlaces, VGA y LVDS. Puntero, gama, frecuencia variable en
  DisplayPort (DCE 8 en adelante), brillo del panel, sonido por HDMI de una salida.
- Interrupciones de blanqueo y enchufe por MSI o línea; sin ellas sondea.
- Copias y rellenos en todas: DMA en Southern Islands (sin firmware) y SDMA desde Sea
  Islands.
- Cola gráfica en todas: RLC y CP (PFP, ME, CE) con `amdgpu/<chip>_{rlc,pfp,me,ce}.bin`
  (en Polaris se prefieren los `_2`). En Volcanic Islands y Polaris el microcódigo de las
  dos colas lo carga el SMU, al que antes se le arranca su firmware
  (`amdgpu/<chip>_smc*.bin`); sin él no hay colas y se dice.
- Cada programa tiene su espacio de direcciones (hasta 15) y manda órdenes a
  `Motor::Copias`, `Motor::Graficos` o `Motor::Computo` (los dos por la cola gráfica).
- Una cola que deja de avanzar se reinicia sola; los trabajos que tenía fallan.
- Suspender y reanudar: apaga salidas y motores, guarda la tabla del GART, vuelve a
  arrancar la gráfica si perdió la energía y lo dice.
- Temperatura en todos y ventilador donde hay tacómetro o PWM legible.

## Órdenes de los programas
`Capacidades::arquitectura` es `gfx6`, `gfx7` o `gfx8`.

- **Copias**: nada, copiar, escribir y rellenar en memoria (formato de DMA en `gfx6`, de
  SDMA después).
- **Gráficos y cómputo**: solo paquetes PM4 de tipo 3 que dibujan, despachan, esperan y
  escriben en memoria, registros de contexto y de sombreadores, y tipo de primitiva, de
  índice y número de instancias. No se admiten órdenes indirectas, cargas de registros,
  `CLEAR_STATE`, `CP_DMA`/`DMA_DATA` ni `COPY_DATA`.
- El programa pone todo el estado que usa (no hay estado de fábrica) y sus superficies son
  lineales: no se cargan las tablas de mosaico.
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

- **Dibujo del sistema**: `dibujar` (no hay sombreadores propios de GCN ni el estado de
  la tubería gráfica), y mezcla, escala y conversión en `operar`.
- **Cola gráfica**: sin MEC (colas de cómputo aparte), sin los valores de fábrica por
  chip, tablas de mosaico, reparto de motores de rasterizado, `CLEAR_STATE` ni ahorro de
  energía del bloque.
- **Video comprimido**: ni UVD (decodificar) ni VCE (codificar).
- **Energía**: el SMC no gobierna relojes ni voltajes (no se arman sus tablas y en SI y
  CI no se arranca); quedan los del BIOS, sin perfiles ni control del ventilador.
  No se reprograma el reloj del bloque de pantalla: un modo que lo pase se rechaza.
- **Pantalla**: planos superpuestos, escala, matriz de color, HDR, 10 bits, YCbCr,
  4096 entradas de gama, HDMI 2.0 (más de 340 MHz), sonido por DisplayPort, MST, DSC,
  modos entrelazados, espectro ensanchado, reparto calculado del ancho de banda (se pide
  urgencia máxima siempre).
- **Reinicio**: se reinician las colas (la de copias y la gráfica, por separado) y las
  interrupciones, y se vuelven a encender las salidas; no hay reinicio de toda la gráfica.

## Pruebas
Las de `probar` en el aparato: BIOS, avance de cada tubería, temperatura, relleno y
copia con el motor comprobando cada palabra, y una escritura desde el espacio de un
programa por cada cola. Nada se ha ejecutado.
