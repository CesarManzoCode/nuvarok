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
| `ih`, `energia`, `copias` | interrupciones, sensores y motor de copias |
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
- Copias y rellenos en Southern Islands (DMA, sin firmware) y Sea Islands (SDMA con
  `amdgpu/<chip>_sdma.bin`), con reinicio del motor si deja de avanzar.
- Suspender y reanudar: apaga salidas y motores, guarda la tabla del GART, vuelve a
  arrancar la gráfica si perdió la energía y lo dice.
- Temperatura en todos y ventilador donde hay tacómetro o PWM legible.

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

- **Gráficos y cómputo**: no se arranca el CP ni el RLC; no hay órdenes de programas,
  espacios de clientes, dibujo, mezcla, escala ni conversión (`abrir_cliente`, `ordenar`,
  `dibujar`).
- **Copias en Volcanic Islands y Polaris**: el microcódigo de SDMA lo carga el SMU, que
  no se arranca.
- **Video comprimido**: ni UVD (decodificar) ni VCE (codificar).
- **Energía**: no se carga el SMC; los relojes quedan como los dejó el BIOS, sin perfiles.
  No se reprograma el reloj del bloque de pantalla: un modo que lo pase se rechaza.
- **Pantalla**: planos superpuestos, escala, matriz de color, HDR, 10 bits, YCbCr,
  4096 entradas de gama, HDMI 2.0 (más de 340 MHz), sonido por DisplayPort, MST, DSC,
  modos entrelazados, espectro ensanchado, reparto calculado del ancho de banda (se pide
  urgencia máxima siempre).
- **Reinicio**: solo se reinician el motor de copias y las interrupciones, y se vuelven a
  encender las salidas; no hay reinicio de toda la gráfica.
- Los fallos de la memoria virtual no se leen.

## Pruebas
Las de `probar` en el aparato: BIOS, avance de cada tubería, temperatura, y relleno y
copia con el motor comprobando cada palabra. Nada se ha ejecutado.
