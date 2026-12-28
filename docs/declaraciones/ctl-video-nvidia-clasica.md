---
id: ctl-video-nvidia-clasica
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/nvidia-clasica
depende_de: [biblioteca, controlador, pantalla, video]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-052]
errores: [E-373]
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
  - ruta: usuario/controladores/video/nvidia-clasica/src/energia.rs#Termico
    huella: ""
    motivo: "Desde Maxwell 2 es lo único que mueve el ventilador una vez que el motor de gráficos ocupó el PMU: un fallo suyo calienta la tarjeta."
  - ruta: usuario/controladores/video/nvidia-clasica/src/relojes.rs#programar
    huella: ""
    motivo: "El orden en que se cambian fuentes, PLL y divisores lo pone el hardware: cambiarlo cuelga la GPU."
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
[I-128](../investigacion/externa/I-128.md) (motores),
[I-139](../investigacion/externa/I-139.md) (color y escalado). Desde Maxwell 2 el motor de gráficos
usa el firmware firmado de `nvidia/<chip>/`; lo demás funciona sin él.

## Qué hace y qué promete

### Orden del código (`src/`)
`chip` (identificación), `bios` (VBIOS: lectura, DCB, guiones, PLL, salidas), `bus`
(GPIO, I²C, AUX), `mem` (VRAM), `conectores`, `dp`, `sor`, `motor`, `canal`, `modo`,
`supervisor`, `ramas` (MST) y `vista` (pantalla), `copias` (PFIFO y motor de copia),
`motores` (motor de gráficos), `energia` (calor y arranque), `relojes` y
`controlador_video` (lo que ve el servicio).

### Lo que se le fija
- **Ventilador** (ciclo fijo o curva; [I-133](../investigacion/externa/I-133.md)): solo donde la placa tiene línea con PWM que el módulo
  maneja, el VBIOS trae su tabla (de ella salen el ciclo mínimo y máximo que se admiten: fuera
  se rechaza) y el ventilador lo puede llevar el módulo: antes de Maxwell 2 siempre; desde
  Maxwell 2 solo después de que lo tomó del PMU (al encender el motor de gráficos). En el
  crítico se suelta lo fijado y se avisa; pasado el umbral de calor va al 100 % por encima de
  lo fijado. Al dormir y al reiniciar la gráfica se olvida (lo vuelve a poner el servicio).
- **Guardia** (`energia/guardia`): desde que se fija, si el módulo pasa 3 s sin atender, se
  suelta o muere por un pánico, el ventilador queda como estaba antes de tocarlo (antes de
  Maxwell 2) o al 100 % (donde ya no lo cuida el PMU). Tras un silencio se vuelve a poner.
- **Topes del reloj de GPC** (Kepler y Maxwell 1): entre el menor y el mayor escalón que cabe
  en el reloj de base y en la tensión. Solo se pide un reloj quieto (no sigue la carga), así
  que los topes mueven el del perfil al escalón más cercano que quepa; `Automatico` se queda
  en el del arranque si cabe. Pedir todo el rango los quita. En crítico se ignoran.

### Arranque
- Lee el VBIOS de la PROM de la placa o de la copia que dejó el firmware.
- Si la placa no está en marcha (secundaria sin arrancar, o tras dormir) corre sus
  guiones de arranque: en Kepler y GM107 el módulo mismo; desde Maxwell 2 carga en el PMU
  el programa DEVINIT del VBIOS y después el que cuida los ventiladores.
- En GP102 en adelante, antes de usar la VRAM, `nvdec/scrubber.bin` abre la memoria que
  arranca protegida. Sin el archivo se sigue y se avisa.
- No toca la pantalla: lee de los registros qué encendió el firmware. Los canales de
  pantalla se abren al primer cambio.
- Pide el BAR1 en modo físico; si el firmware lo dejó en virtual, falla y lo dice. Los
  búferes salen de los 64 MiB a los 512 MiB de la VRAM.

### Pantalla
- Canales EVO (Kepler a Pascal) y NVDisplay (Volta, con ventanas). Un cambio de modo va en
  dos tandas, cada una con su supervisor; si la segunda falla vuelve a lo que había.
- LVDS, TMDS (DVI y HDMI, con AVI, infotrama del fabricante y SCDC sobre 340 MHz),
  DisplayPort y eDP (entrenamiento de [pantalla](pantalla.md), vuelto a entrenar si se
  cae), VGA y DVI-A por DAC en EVO. Un VGA sin EDID se detecta por la carga del DAC.
- MST: recorre los concentradores, cada monitor es un conector propio, reparte las
  ranuras y comprueba el ancho; 8 bits por color, o 10 si se piden (o con HDR) y el monitor
  llega. El I²C del monitor va por el concentrador (hasta 32 bytes escritos y 128 leídos).
- Plano principal: recorte y escalado hasta la mitad, a una zona dentro de la pantalla. El
  recorte solo mueve el origen; lo demás usa el escalador de la cabeza, con 2 tomas, y
  cambiarlo es volver a encender la cabeza. El ancho que filtra se le pregunta al chip. El
  puntero se lleva a la zona escalada y se escala con ella.
- Matriz de color 3×3 (coeficientes de -4 a 4), antes de la tabla de color, sobre el plano
  principal y el superpuesto RGB; el puntero no pasa por ella.
- Un plano superpuesto por pantalla (RGB y YUYV/UYVY), sin escalar ni girar; en EVO va
  opaco.
- HDR por HDMI (metadatos) y, en Volta, por DisplayPort (paquete secundario; sin BT.2020
  ni DCI-P3, y con 10 bits si el monitor y el enlace llegan). BT.2020 y DCI-P3, salida de
  10 bits por el difuminado, YCbCr 4:4:4 por HDMI y DisplayPort y 4:2:2 por HDMI. Por HDMI
  en RGB o 4:4:4 van 8 bits aunque se pidan más. Modos entrelazados en VGA, DVI y HDMI.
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

### Energía y calor
- Temperatura de la GPU y vueltas del ventilador; reloj de GPC en todos, y el de memoria
  en Kepler y Maxwell 1.
- Perfiles en Kepler y Maxwell 1: `Ahorro` pone el estado más bajo del VBIOS y
  `Rendimiento` el escalón más alto del mayor que no pase del reloj de base ni de los
  límites de tensión; `Automatico` vuelve a como arrancó. Cambia relojes del núcleo y
  tensión; la memoria queda como está.
- Ventilador: PWM de la línea GPIO en Kepler; desde Maxwell 1, el del sensor térmico.
  Antes de Maxwell 2 sigue la curva del VBIOS. Desde Maxwell 2 lo lleva el programa del
  VBIOS en el PMU hasta que el motor de gráficos se va a encender: entonces, antes del
  arranque seguro, lo toma el módulo (también si al empezar el PMU está parado, y tras
  reiniciar el chip) y lo mira cada medio segundo. Sin curva en el VBIOS usa 40 % a
  40 °C hasta 100 % a 85 °C.
- Si no se puede leer la temperatura o pasa el umbral del VBIOS (90 °C si no dice), va al
  100 %. En el crítico (105 °C si no dice) se apagan los motores y se bajan los relojes
  (donde se puede); vuelven al bajar de 80 °C.
- Si el ventilador no se puede llevar (su línea no es un PWM conocido, o el PWM no toma lo
  que se le escribe), el motor de gráficos no se enciende y se dice por qué. Una placa sin
  línea de ventilador (portátiles) no lo lleva ella: solo se vigila la temperatura.
- Reiniciar pide al núcleo el reinicio del chip entero y lo arma de nuevo (la memoria de
  video se pierde); si no se puede, rearma pantalla y motores.
- Dormir apaga las pantallas y los motores; despertar pone la placa en marcha si hace
  falta. La memoria de video se pierde (`retomado`) y los búferes quedan sin contenido.

## Se toca libremente
Textos, plazos y el reparto de la VRAM por arriba. Los umbrales de calor por defecto y el paso
del ventilador.

## No tocar sin revisar
Ver las zonas protegidas. Además, los desplazamientos de métodos en `modo` y los formatos
de RAMFC y de páginas en `copias` vienen de [I-091](../investigacion/externa/I-091.md):
se cotejan antes de cambiarlos. Los de `motores` vienen de
[I-128](../investigacion/externa/I-128.md); `tablas` y `sombreador` son generados y no se
editan a mano.

## Dónde tener más cuidado
- Cada registro se coteja para cada generación que lo usa: el ventilador se escribía con
  los de Kepler en todas ([E-373](../errores/E-373.md)).
- Nada se ha compilado ni probado, ni hay máquina de prueba con NVIDIA: todo lo que dice
  esta hoja es lo que el código pretende.
- La VRAM por debajo de 64 MiB no se reparte: ahí suele estar la imagen del firmware.
- PFIFO es de todos: reiniciarlo para el motor de copia tira los canales de gráficos. Por
  eso `copias` no lo reinicia mientras esté compartido.
- El arranque seguro deja sin su programa al PMU (al cargar en Maxwell 2 y GP100, al
  descargar en los demás) y desde ahí el ventilador depende del módulo: hay que mirar
  temperatura y ventilador la primera vez que se use el motor en una placa así. Si el
  servicio muere sin que nadie haya fijado el ventilador (no hay guardia), se queda como
  estaba y solo queda la protección del chip.
- Que desde Maxwell 2 el PWM del ventilador obedezca fuera del firmware no está
  confirmado: se comprueba leyendo lo escrito y, si no, no se enciende el motor.
- El reloj de GPC desde Maxwell 2 se lee con los registros de Fermi en adelante, sin
  confirmar en esos chips.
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
| Frecuencia variable: NVDisplay tiene métodos para parar el refresco, pero cómo se suelta no está publicado | `NoSoportado` |
| Giro y opacidad del plano principal, achicarlo a menos de la mitad, sacarlo de la pantalla, escalar en entrelazado | `aplicar` y `comprobar`: `NoSoportado` |
| Plano superpuesto junto con el principal escalado o movido, matriz con un superpuesto YCbCr | `NoSoportado` |
| Más de un plano superpuesto (EVO solo tiene uno), escalarlo (EVO no puede; Volta sin confirmar) o girarlo, mezclarlo en EVO, DSC | `NoSoportado` |
| HDR por DisplayPort y HDMI 4K en EVO; BT.2020 y DCI-P3 en HDR o YCbCr por DisplayPort | `NoSoportado` |
| Color profundo de 10 y 12 bits por HDMI en RGB y 4:4:4: el reloj no está publicado | La salida va a 8 bits |
| YCbCr 4:2:0 (no lo hace la pantalla de estos chips) y sus modos; 4:2:2 por DisplayPort | `NoSoportado`, diciendo que el modo solo entra en 4:2:0 |
| Entrelazados por DisplayPort y por el panel (NVIDIA los rechaza) | `NoSoportado` |
| Cambiar el reloj de la memoria en Kepler y Maxwell 1 (hay que reentrenarla) | Queda el del arranque |
| Cambiar relojes y tensión desde Maxwell 2: solo puede el firmware firmado, y NVIDIA no publica uno que lo ofrezca | `fijar_perfil`: `NoSoportado` con su porqué |
| Reloj de la memoria desde Maxwell 2 | `medidas` no lo trae |
| Cambio en medio de un cuadro y aviso de cuándo entra; aviso de blanqueo por interrupción | `Inmediato` y `ConAviso`: `NoSoportado`; `avisar_vsync` falso |
| Codificadores externos y salidas de TV | El conector no aparece; queda en el diario |
| Mostrar memoria de otra gráfica (sin fuente de que la pantalla la lea) | `importar`: `NoSoportado` |
| Volver a la imagen del firmware si no está en los primeros 64 MiB de la VRAM o usa máscaras propias | `restaurar` usa la imagen leída del motor (EVO) o dice que no sabe dónde está |
| Cambiar de estado solo según la carga, y apagar relojes de motores sin uso | El perfil lo elige quien usa la máquina |
| Límite de consumo y lectura del consumo: no hay fuente pública de cómo lo hace valer el firmware | `limite_potencia` y `fijar_limite_potencia`: `NoSoportado` |
| Topes al reloj de la memoria, y a cualquier reloj desde Maxwell 2 | `rango_reloj` y `fijar_reloj`: `NoSoportado` |
| Fijar el ventilador desde Maxwell 2 mientras lo lleva el PMU, o sin tabla de ventilador en el VBIOS | `fijar_ventilador`: `NoSoportado` con su porqué |
| Ventiladores de un controlador externo por I²C | No se tocan |
