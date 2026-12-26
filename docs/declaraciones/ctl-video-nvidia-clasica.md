---
id: ctl-video-nvidia-clasica
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/nvidia-clasica
depende_de: [biblioteca, controlador, pantalla, video]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-052]
errores: []
zonas_protegidas:
  - ruta: usuario/controladores/video/nvidia-clasica/src/mem.rs#Vram
    huella: ""
    motivo: "Reparte la memoria de video por encima de lo que dejó a la vista el firmware: un tramo mal repartido pisa la imagen o las tablas de la placa."
  - ruta: usuario/controladores/video/nvidia-clasica/src/supervisor.rs#paso
    huella: ""
    motivo: "El orden de lo que se hace en cada paso lo pone el hardware: cambiarlo deja la pantalla sin señal o el motor colgado."
  - ruta: usuario/controladores/video/nvidia-clasica/src/energia.rs#arranque_pmu
    huella: ""
    motivo: "Ejecuta en el PMU el programa del VBIOS que configura la placa entera (memoria incluida)."
---

# ctl-video-nvidia-clasica

Módulo de las gráficas NVIDIA sin GSP: **Kepler** (GK104, GK106, GK107, GK110, GK208),
**Maxwell** (GM107, GM108, GM200, GM204, GM206), **Pascal** (GP100, GP102, GP104, GP106,
GP107, GP108) y **Volta** (GV100). La generación se lee de `NV_PMC_BOOT_0`; las reglas
cubren sus identificadores PCI de clase 03.00 y 03.02. Investigación:
[I-091](../investigacion/externa/I-091.md). No usa firmware de `/usr/lib/firmware`.

## Qué hace y qué promete

### Orden del código (`src/`)
`chip` (identificación), `bios` (VBIOS: lectura, DCB, guiones, PLL, salidas), `bus`
(GPIO, I²C, AUX), `mem` (VRAM), `conectores`, `dp`, `sor`, `motor`, `canal`, `modo`,
`supervisor` y `vista` (pantalla), `copias` (PFIFO y motor de copia), `energia` y
`controlador_video` (lo que ve el servicio).

### Arranque
- Lee el VBIOS de la PROM de la placa o de la copia que dejó el firmware.
- Si la placa no está en marcha (secundaria sin arrancar, o tras dormir) corre sus
  guiones de arranque: en Kepler y GM107 el módulo mismo; desde Maxwell 2 carga en el PMU
  el programa DEVINIT del VBIOS y después el que cuida los ventiladores.
- No toca la pantalla: lee de los registros qué encendió el firmware. Los canales de
  pantalla se abren al primer cambio.
- Pide el BAR1 en modo físico; si el firmware lo dejó en virtual, falla y lo dice. Los
  búferes salen de los 64 MiB a los 512 MiB de la VRAM.

### Pantalla
- Canales EVO (Kepler a Pascal) y NVDisplay (Volta, con ventanas). Un cambio de modo va en
  dos tandas, cada una con su supervisor; si la segunda falla vuelve a lo que había.
- LVDS, TMDS (DVI y HDMI, con AVI, infotrama del fabricante y SCDC sobre 340 MHz),
  DisplayPort y eDP (entrenamiento de [pantalla](pantalla.md), vuelto a entrenar si se
  cae), VGA y DVI-A por DAC en EVO.
- Solo acepta modos que el monitor declare, o el que ya muestra.
- Puntero hasta 256×256, gama de 1024 entradas, superficies de 8 y 10 bits y RGB565.
- Conexión en caliente por las señales GPIO, que el servicio sondea; sin interrupciones.
  El blanqueo se sigue por la línea del barrido.
- Sonido por HDMI y DisplayPort (ELD). Brillo del panel por AUX o por el PWM del SOR.
- `restaurar` vuelve a encender lo del firmware con su modo e imagen.

### Memoria y copias
Un canal de PFIFO con un motor de copia (clases A0B5 a C3B5), con sus tablas de páginas
(versión 1 en Kepler y Maxwell, 2 desde Pascal). Rellena y copia rectángulos entre VRAM y
memoria del sistema fijada. Los datos van con direcciones físicas. Una copia que no
termina en plazo se da por perdida y el canal se arma de nuevo.

### Energía
- Temperatura de la GPU y vueltas del ventilador; relojes de GPC y memoria en Kepler y
  Maxwell 1.
- El ventilador queda como lo manejan la placa y su firmware. A 95 °C va al máximo; a
  80 °C vuelve a como estaba. Desde Maxwell 2 la placa puede ignorarlo.
- Dormir apaga las pantallas y para el canal de copia; despertar pone la placa en marcha
  si hace falta. La memoria de video se pierde (`retomado`) y los búferes quedan sin
  contenido.

## Se toca libremente
Textos, plazos, el reparto de la VRAM por arriba y el umbral del ventilador.

## No tocar sin revisar
Ver las zonas protegidas. Además, los desplazamientos de métodos en `modo` y los formatos
de RAMFC y de páginas en `copias` vienen de [I-091](../investigacion/externa/I-091.md):
se cotejan antes de cambiarlos.

## Dónde tener más cuidado
- Nada se ha compilado ni probado, ni hay máquina de prueba con NVIDIA: todo lo que dice
  esta hoja es lo que el código pretende.
- La VRAM por debajo de 64 MiB no se reparte: ahí suele estar la imagen del firmware.
- Los guiones del VBIOS son datos de la placa: un registro fuera del BAR0 se salta y se
  anota.

## Pruebas
`ControladorVideo::probar`: VBIOS y DCB (`Bios`), EDID de cada monitor conectado
(`Pantalla`), relleno y copia comprobados (`Motores`, `Aceleracion`). `Dibujo` dice que
no está soportado.

## Lo que falta
| Falta | Qué contesta el código |
|---|---|
| Motor de gráficos: dibujo, 3D, cómputo y trabajos de programas. Pide cargar FECS y GPCCS (firmados desde Maxwell 2, por el ACR; en Kepler y GM107 no se distribuyen) y armar el contexto | `abrir_cliente`, `mapear`, `ordenar`, `dibujar`: `NoSoportado`; `motores` vacío, `dibuja` falso |
| Video comprimido (NVDEC, NVENC): sin firmware distribuido ni escrito el manejo | `abrir_codec`: `NoSoportado`; `codecs` vacío |
| Cambiar relojes y voltaje; relojes leídos en Maxwell 2, Pascal y Volta | `fijar_perfil`: `NoSoportado` con su porqué; `medidas` sin relojes |
| Mezclar, escalar y convertir en 2D | `operar`: `NoSoportado` |
| MST (varios monitores por un DisplayPort) | `mst` falso; se maneja el primer flujo |
| Planos superpuestos, escalado, giro, matriz de color, HDR, YCbCr, frecuencia variable, DSC, modos entrelazados | `aplicar` y `comprobar`: `NoSoportado` |
| Cambio en medio de un cuadro y aviso de cuándo entra; aviso de blanqueo por interrupción | `Inmediato` y `ConAviso`: `NoSoportado`; `avisar_vsync` falso |
| Codificadores externos y salidas de TV | El conector no aparece; queda en el diario |
| Detectar un monitor VGA sin EDID por la carga del DAC | Sale como no conectado |
| Reiniciar el chip entero | `reiniciar` apaga y vuelve a armar los canales de pantalla y el de copia |
| Mostrar memoria de otra gráfica | `importar`: `NoSoportado` |
| Volver a la imagen del firmware si no está en los primeros 64 MiB de la VRAM o usa máscaras propias | `restaurar` usa la imagen leída del motor (EVO) o dice que no sabe dónde está |
| Limpiar la zona protegida de VRAM en GP102 a GP108 (programa `scrubber` de NVDEC), si el firmware de la máquina no lo hizo | No se comprueba |
| Ahorro de energía con la máquina despierta (apagado de relojes y estados de rendimiento) | La gráfica queda como la dejó el firmware |
