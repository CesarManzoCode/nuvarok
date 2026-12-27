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
  - ruta: usuario/controladores/video/nvidia-clasica/src/motores/acr.rs#Acr
    huella: ""
    motivo: "El arranque seguro cierra una zona de la memoria de video que ya nadie puede escribir: si se suelta sin devolverla, el reparto entrega memoria muerta."
  - ruta: usuario/controladores/video/nvidia-clasica/src/motores/revisor.rs#revisar
    huella: ""
    motivo: "Es lo que impide que las órdenes de un programa toquen el planificador, el microcódigo o memoria por dirección física."
---

# ctl-video-nvidia-clasica

Módulo de las gráficas NVIDIA sin GSP: **Kepler** (GK104, GK106, GK107, GK110, GK208),
**Maxwell** (GM107, GM108, GM200, GM204, GM206), **Pascal** (GP100, GP102, GP104, GP106,
GP107, GP108) y **Volta** (GV100). La generación se lee de `NV_PMC_BOOT_0`; las reglas
cubren sus identificadores PCI de clase 03.00 y 03.02. Investigación:
[I-091](../investigacion/externa/I-091.md) (pantalla, memoria, copias, energía) e
[I-128](../investigacion/externa/I-128.md) (motores). Desde Maxwell 2 el motor de gráficos
usa el firmware firmado de `nvidia/<chip>/`; lo demás funciona sin él.

## Qué hace y qué promete

### Orden del código (`src/`)
`chip` (identificación), `bios` (VBIOS: lectura, DCB, guiones, PLL, salidas), `bus`
(GPIO, I²C, AUX), `mem` (VRAM), `conectores`, `dp`, `sor`, `motor`, `canal`, `modo`,
`supervisor` y `vista` (pantalla), `copias` (PFIFO y motor de copia), `motores` (motor de
gráficos), `energia` y `controlador_video` (lo que ve el servicio).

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

### Motor de gráficos (`src/motores/`)
- Se enciende la primera vez que se usa, no al arrancar: un fallo suyo no toca la
  pantalla. Si no arranca, `motores` queda vacío, `dibuja` falso y el porqué sale como
  aviso; se reintenta al reiniciar la gráfica, al despertar y al probarlo.
- Microcódigo de FECS y GPCCS: en Kepler y Maxwell 1, el de nouveau, dentro del módulo
  (`tablas`); desde Maxwell 2, el firmado de NVIDIA, por el ACR en el PMU (Maxwell 2,
  GP100) o en SEC2 (GP102 en adelante, donde antes `nvdec/scrubber.bin` limpia la zona
  protegida si hace falta).
- Cada programa tiene su canal, su contexto y su espacio de direcciones, sin privilegio:
  solo alcanza lo que mapeó. Sus direcciones acaban en 2^40 en Kepler y Maxwell. Un búfer
  destruido que sigue en un espacio se conserva hasta que se quita.
- `ordenar` acepta las clases del chip en los subcanales fijos (3D 0, cómputo 1, datos 2,
  2D 3, copia 4) y rechaza los métodos del planificador, los del microcódigo, las macros
  y las copias por dirección física. `arquitectura` es el nombre del chip (`gm107`). Tras
  un `dibujar`, el subcanal 1 queda con la clase de cómputo y el estado del módulo.
- `dibujar` va por cómputo: el procesador lee los vértices, aplica la matriz, recorta y
  calcula aristas y planos; cada triángulo es un lanzamiento de un sombreador del módulo
  (color, textura con el téxel vecino, textura bilineal). Cobertura exacta en enteros,
  con la regla de la arista de arriba y la izquierda. Solo se espera entre triángulos que
  se montan. Los vértices se leen al llamar: después se pueden cambiar.
- La profundidad es de `f32` por píxel, línea tras línea, sin relleno entre líneas.
- 2D: escalar y convertir por la clase 902D; mezclar por cómputo, solo en 32 bits; llenar
  y copiar siguen por el motor de copia, salvo que haya algo 2D en marcha. Origen y
  destino que se pisan en el mismo búfer solo se aceptan al copiar.
- Cuelgue: `vigilar` y las esperas miran los errores de PFIFO, de la MMU y del motor, y si
  un canal no avanza en 10 s. Se reinicia el motor; pierden sus trabajos los canales
  culpables y el que lo tuviera ocupado, y los demás siguen. A la cuarta vez seguida, sin
  que nada termine entre medio, no se usa más. El aviso lleva el estado completo.
- Al dormir se anulan los trabajos y se van los espacios; al reiniciar la gráfica los
  espacios siguen y sus canales se vuelven a abrir al usarlos.

### Energía
- Temperatura de la GPU y vueltas del ventilador; relojes de GPC y memoria en Kepler y
  Maxwell 1.
- El ventilador queda como lo manejan la placa y su firmware. A 95 °C va al máximo; a
  80 °C vuelve a como estaba. Desde Maxwell 2 la placa puede ignorarlo.
- Dormir apaga las pantallas y los motores; despertar pone la placa en marcha
  si hace falta. La memoria de video se pierde (`retomado`) y los búferes quedan sin
  contenido.

## Se toca libremente
Textos, plazos, el reparto de la VRAM por arriba y el umbral del ventilador.

## No tocar sin revisar
Ver las zonas protegidas. Además, los desplazamientos de métodos en `modo` y los formatos
de RAMFC y de páginas en `copias` vienen de [I-091](../investigacion/externa/I-091.md):
se cotejan antes de cambiarlos. Los de `motores` vienen de
[I-128](../investigacion/externa/I-128.md); `tablas` y `sombreador` son generados y no se
editan a mano.

## Dónde tener más cuidado
- Nada se ha compilado ni probado, ni hay máquina de prueba con NVIDIA: todo lo que dice
  esta hoja es lo que el código pretende.
- La VRAM por debajo de 64 MiB no se reparte: ahí suele estar la imagen del firmware.
- PFIFO es de todos: reiniciarlo para el motor de copia tira los canales de gráficos. Por
  eso `copias` no lo reinicia mientras esté compartido.
- En Maxwell 2 y GP100 el arranque seguro ocupa el PMU, donde corría el programa del VBIOS
  que cuida los ventiladores: hay que mirar la temperatura la primera vez que se use el
  motor en una de esas placas.
- La codificación de los sombreadores no se pudo pasar por un desensamblador: si un
  dibujo falla con «sombreador» en el aviso, se empieza por ahí.
- Los guiones del VBIOS son datos de la placa: un registro fuera del BAR0 se salta y se
  anota.

## Pruebas
`ControladorVideo::probar`: VBIOS y DCB (`Bios`), EDID de cada monitor conectado
(`Pantalla`), relleno y copia por el motor de copia y cada operación 2D con sus píxeles
comprobados (`Motores`, `Aceleracion`), y un cuadro con dos caras, profundidad y diagonal
compartida, mirado píxel por píxel, más el rechazo de memoria ajena (`Dibujo`).

## Lo que falta
| Falta | Qué contesta el código |
|---|---|
| Video comprimido. NVIDIA solo entrega el microcódigo dentro de su controlador (`nvidia.ko`). Kepler, para decodificar: `nouveau/nvXX_fuc084`, `nouveau/nvXX_fuc085` y `nouveau/nvXX_fuc086` (XX, el número del chip); NVENC de Kepler y todo desde Maxwell 1: sin nombre de archivo suelto. Tampoco está escrito el manejo | `abrir_codec`: `FaltaFirmware` con los nombres; `codecs` vacío; sale en pantalla al arrancar |
| Sombreadores propios de un programa en `dibujar`: el contrato de `Programa` es el de GCN | `NoSoportado`; con `ordenar` sí se pueden usar los suyos |
| Dibujo por el motor 3D (rasterizador, ROP, compresión). Hoy es un lanzamiento por triángulo, lento con miles de triángulos pequeños | Dibuja igual, más despacio |
| Suavizado de bordes, texturas con niveles y texturas de menos de 32 bits en `dibujar` | No están en el contrato |
| `Motor::Copias` para programas en Volta y donde el chip no tenga motor de copia junto al de gráficos | `motores` no lo trae; `ordenar`: `NoSoportado` |
| Macros del motor 3D en las órdenes de un programa | `ordenar`: `Rechazado` |
| Convertir de 10 bits sin alfa a un formato con alfa; mezclar en RGB565 | `operar`: `NoSoportado` |
| Escalar bilineal un trozo: por arriba y por la izquierda el filtro puede tomar un píxel de fuera del trozo | Se hace con ese borde |
| Avisos del motor por interrupción | Se sondea: un cuelgue se nota al esperar o en `vigilar` |
| Cambiar relojes y voltaje; relojes leídos en Maxwell 2, Pascal y Volta | `fijar_perfil`: `NoSoportado` con su porqué; `medidas` sin relojes |
| MST (varios monitores por un DisplayPort) | `mst` falso; se maneja el primer flujo |
| Planos superpuestos, escalado, giro, matriz de color, HDR, YCbCr, frecuencia variable, DSC, modos entrelazados | `aplicar` y `comprobar`: `NoSoportado` |
| Cambio en medio de un cuadro y aviso de cuándo entra; aviso de blanqueo por interrupción | `Inmediato` y `ConAviso`: `NoSoportado`; `avisar_vsync` falso |
| Codificadores externos y salidas de TV | El conector no aparece; queda en el diario |
| Detectar un monitor VGA sin EDID por la carga del DAC | Sale como no conectado |
| Reiniciar el chip entero | `reiniciar` apaga y vuelve a armar los canales de pantalla y los motores |
| Mostrar memoria de otra gráfica | `importar`: `NoSoportado` |
| Volver a la imagen del firmware si no está en los primeros 64 MiB de la VRAM o usa máscaras propias | `restaurar` usa la imagen leída del motor (EVO) o dice que no sabe dónde está |
| Ahorro de energía con la máquina despierta (apagado de relojes y estados de rendimiento) | La gráfica queda como la dejó el firmware |
