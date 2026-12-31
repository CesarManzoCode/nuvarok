---
id: sistema
tipo: declaracion
capa: pieza
codigo: usuario/sistema
depende_de: [comun, biblioteca, nucleo, entorno, teclado, archivos, usuarios, ancla, configuracion, instalador, interprete, usb, entrada, disco, video, red, hora, sonido, bluetooth, politica-energia, respaldo, dibujo, distribuciones, linux, wifi, impresion, modem, buses]
decisiones: [D-012, D-025, D-028, D-029, D-032, D-033, D-034, D-035, D-044, D-055, D-057, D-059, D-065]
errores: [E-270, E-275, E-282, E-288, E-389, E-420, E-433, E-445, E-448, E-458, E-453, E-471, E-480]
zonas_protegidas:
  - ruta: usuario/sistema/src/levantar.rs#montar_disco
    huella: ""
    motivo: "Lo único que escribe en un medio: solo particiones de sistema, primero las del disco de arranque."
  - ruta: usuario/sistema/src/sesion.rs#abrir
    huella: ""
    motivo: "Una conexión sin identificar con ancla o configuracion tiene más que la de la persona."
  - ruta: usuario/sistema/src/instalar.rs#instalar
    huella: ""
    motivo: "La cuenta del dueño no puede quedar sin contraseña en una instalación."
---

# sistema

## Qué hace y qué promete
`sistema.elf`: la entrada a Nuvarok. `inicio` lo lanza con las
conexiones de `entorno::sistema::recibe`, y queda con la consola hasta que la
máquina se apaga. El contrato con los programas está en `entorno::sistema`.

- **Servicios** (`levantar.rs`): su propio `archivos` (raíz en memoria, una sola
  vez), la partición de sistema del disco de la instalación en `/disco` con
  `/sistema` y `/personas` enlazados a ella, y `usuarios`, `ancla` y
  `configuracion`. Sin partición, todo queda en memoria. Con la partición
  montada entrega a `bluetooth` su conexión con los archivos, donde guarda los
  vínculos (no en las pruebas). Al volver a levantar
  lleva lo sucio al medio, termina todos los servicios a la vez ([E-275](../errores/E-275.md)) y desmonta
  todo lo que haya sobre el aparato USB, también lo montado por `ancla`.
- **Emparejamientos de la red** (2026-12-28, escrito, sin compilar ni probar): con la
  partición montada le da a [red](red.md) una conexión con `archivos` (no en las pruebas).
- **Volúmenes de varios discos** (2026-12-27, escrito, sin compilar ni probar): con servicio
  `disco` lanza [capas](capas.md) en un grupo propio y le da al `ancla` una conexión. Al soltar
  los servicios lo cierra después de desmontar. En modo de prueba no se lanza. Si cae
  estando en uso, se levanta otra, hasta tres veces, y se le da al `ancla` sin tocar los
  demás servicios ni la sesión; lo que se perdió se dice en la consola.
- **Wi-Fi**: `base.wifi` es la conexión que da `inicio`. Al levantar, y con los directorios
  puestos, le pasa a [wifi](wifi.md) una conexión con `archivos` para guardar las redes y un
  canal que atiende el hilo «equipo-wifi», que lee las variables de UEFI si se conecta una
  tarjeta Intel en marcha;
  en modo de prueba, no.
- **Disco que no sirve**: partición dañada, sin terminar de instalar o que no
  monta: se dice por qué y se elige seguir en memoria, reinstalar o reiniciar.
  Nunca se queda sin terminal.
- **Servicio que cae**: se cierra la sesión y se vuelve a levantar, hasta tres
  veces; entrar con nombre y contraseña vuelve a contar desde cero.
- **Entrada**: sin instalación abre la sesión del dueño y corre
  `instalador.elf` y después el intérprete. Con instalación pide nombre y
  contraseña (el dueño también entra con el super sudo), o entra sola la cuenta
  de `sistema.entrada_automatica`. Después corre `sistema.al_entrar` con
  `interprete.elf -c`, y el escritorio si lo dice
  `sistema.escritorio_al_entrar`.
- **Huella** (2026-12-27, escrito, sin compilar ni probar): al lanzar `usuarios` le pasa la
  conexión con [plataforma](plataforma.md) que maneja huellas, pedida a `buses` sin esperar.
  En la consola, tras el nombre, si la cuenta activó entrar con huella se lee el dedo mientras
  se pide la contraseña, que sigue valiendo; si el dedo falla queda la contraseña.
- **Personalidad** (P-13, D-055): la elige el usuario en `sistema.personalidad`.
  Con «ninguna» no se lanzan `linux.elf` ni `distribuciones.elf` ni se dan
  conexiones con ellas. El instalador las pide él, ya elegida la personalidad.
  Con «linux», `linux.elf` se lanza si hay alguna distribución o si alguien la pide.
- **Linux** (D-044): `/linux` se enlaza a la partición como `/sistema`.
  `distribuciones.elf` arranca con el primer programa que la necesita (archivos del dueño, red,
  ancla, configuración). Cada sesión tiene su `linux.elf`, en su grupo (ahí se
  paga la memoria de los programas de Linux) y con zona huésped; se lanza con
  el primer programa que la necesita y no se espera a que conteste. Cada
  programa recibe conexiones con las dos (el instalador, solo con
  `distribuciones`). Si una muere se dice y se vuelve a levantar para lo
  siguiente, sin cerrar la sesión; `CANAL` da la conexión nueva.
- **Impresión**: `base.impresion` es la primera conexión con [impresion](impresion.md), que da
  `inicio`; `CANAL` `impresion` saca de ella otra sin esperar respuesta, y ese primer mensaje
  es lo que lo hace arrancar. Antes le entrega por esa primera conexión, una vez cada una, una
  conexión con `archivos` para lo que recuerda (al arrancar, si ya había algo guardado) y una con
  `buses` limitada a los puertos paralelo.
- **Periféricos**: `base.buses` es la primera conexión con [buses](buses.md), la única sin
  límite. `CANAL` `buses` saca de ella otra, limitada a las clases de periférico, para
  cualquier programa, también el intérprete. Con el disco montado le pasa además una conexión
  con `archivos` para guardar lo negado. Todo se pide sin esperar respuesta.
- **Lo que pide el super sudo** (`concesiones.rs`, 2026-12-27, escrito, sin compilar ni
  probar): `CANAL` `buses.entero`, `modem.entero`, `camara.entero` y `red`. El derecho es de la sesión, no del
  programa ([E-420](../errores/E-420.md)): con la conexión de la sesión con [ancla](ancla.md)
  pide `VIGIA` de `aparatos`, que falla si no está abierto y da un canal que el ancla cierra
  al bajar, vencer o irse la sesión. Entonces, y al cerrar la sesión, `sistema` quita lo dado
  (`REVOCAR` en `buses`, en [red](red.md) y en [camara](camara.md), por una marca). Si la configuración deja
  `aparatos` sin proteger, se dan sin levantar nada. A la vez lleva 32; al pasarse quita la
  más vieja.
- **Cámara detrás de la gráfica**: al levantar, si [video](video.md) ofrece el ISP de una
  gráfica, `sistema` crea un canal, le da un extremo a `video` y el otro a
  [camara](camara.md), que se arranca solo entonces. Su conexión con `video` es la única,
  con la primera, que puede pedirlo. (2026-12-28, escrito, sin compilar ni probar.)
- **Audio por el cable de la gráfica**: al levantar, si [video](video.md) ofrece la puerta del
  sonido (gráficas que la necesitan, o una dedicada con sonido), `sistema` crea un canal y da un
  extremo a `video` y el otro a [sonido](sonido.md). Si no la ofrece, a `sonido` no se le dice
  nada, y se vuelve a preguntar cada vez que `video` avisa `GRAFICAS`; al volver a levantar los
  servicios se da de nuevo. Su conexión con `sonido` es la de mando. (2026-12-28,
  escrito, sin compilar ni probar.)
- **Cámaras**: `CANAL` `camara` da una conexión a nombre de quien la pide, nunca la del
  dueño ([E-389](../errores/E-389.md)). De cada programa se recuerda por cuenta de cuál
  corre: el primero de quienes lo lanzaron que no sea el intérprete, las aplicaciones ni el
  escritorio; esos tres hacen lo que se les pide, y su conexión va a nombre de ese.
- **Programas**: cada uno recibe su `entorno::sesion` en el grupo de la sesión,
  con conexiones que ya llevan la identidad de la persona; si no se pudo
  identificar la de `ancla` o la de `configuracion`, la recibe muerta. Los
  servicios del paquete no se lanzan.
- **Consola**: es el anfitrión de `entorno::terminal`. El teclado llega de
  [entrada](entrada.md) y, si no está, no da los avisos o se corta, de `usb`;
  lo traduce [teclado](teclado.md). El escritorio recibe además `entrada`. Con el escritorio a la vista no toma
  teclas; si el escritorio cae, dice el código y vuelve. Ctrl+Alt+Supr ofrece
  reiniciar. Cada entrada avisa actividad a `politica-energia`, como mucho una
  vez por segundo. Lo que escribe el programa pasa por `dibujo::rejilla`, que
  le contesta sus consultas y deja en la consola del núcleo lo que ella sabe
  mostrar.
- **Aparatos** (`aparatos.rs`, orden `APARATOS`, [E-448](../errores/E-448.md); probado en la máquina real el 2026-12-31, menos los
  datos del equipo, [E-480](../errores/E-480.md)): discos con sus particiones, USB, pantallas, sensores y datos del equipo, para cualquier programa de la sesión.
  Se pregunta en un hilo con conexiones propias, y la respuesta llega por un canal: un aparato que tarda no detiene la
  sesión. Ocho preguntas a la vez como mucho. La tabla de particiones de un disco vale 60 s. No da las series del equipo.
- **Pantallas** (`monitores.rs`, orden `PANTALLAS`): las gráficas y los monitores, preguntados
  al servicio de video en el momento. Lee cada monitor: tarda decenas de milisegundos
  (2026-12-26, escrito, sin compilar ni probar).
- **Energía**: apagan, reinician y suspenden el dueño o quien tenga
  `maquina.apagar`. Antes se cierran las sesiones y se vacía y desmonta; si
  `politica-energia` no puede, se usa el recurso raíz.
- **Instalar** (`instalar.rs`, orden `INSTALADO`): vuelve a levantar sobre el
  disco, crea la persona con su directorio en `/personas`, el grupo
  `configuracion` (dueño de los archivos de configuración de la máquina) y los derechos
  `maquina.apagar` y `volumenes.montar`, define el super sudo y le pone a la
  cuenta del dueño una contraseña al azar guardada en `/sistema/dueno.clave`
  (solo la lee el dueño). Ese archivo marca que la instalación terminó. Si algo
  falla después de levantar, se dice y se vuelve al comienzo. Si después el
  instalador pide `CANAL`, recibe conexiones de la sesión nueva (también la de
  su `linux.elf`, que estrena la distribución) y se espera a
  que termine antes de entrar.
- **Configuración** (`aplicar.rs`): en su propio hilo aplica al arrancar y en
  cada cambio `energia.*`, `hora.*`, `red.*`, `sonido.*`, `bluetooth.*`, `memoria.respaldo`
  (solo memoria comprimida, sin disco), `cuentas.*`, `sistema.nombre` y
  `teclado.distribucion`; lo que no se puede aplicar se dice completo.
  Si el [sonido](sonido.md) todavía no tiene ninguna salida que se pueda usar,
  antes de aplicarle el volumen le pide `REVISAR`, que contesta cuando terminan
  sus cargas.
  `energia.boton_encendido = hibernar` no se aplica. `hora.zona` la aplica quien
  muestra la hora; lo del escritorio, `escritorio.elf`.

**Mediciones** ([medicion](medicion.md), [D-065](../decisiones/D-065.md); probado en la máquina real el 2026-12-30): anota los momentos de la entrada. El
aplicador le pasa a [inicio](inicio.md) `medicion.activa` y `medicion.limite_mb` al guardarse; si falla se dice como cualquier
clave. Con instalación recuerda la medición encendida en la variable UEFI `NuvarokMidiendo`, para que el
[cargador](arranque.md) arranque ya midiendo. Al apagar, reiniciar o soltar los discos pide que se guarde lo último **antes** de
desmontar; espera 90 s como mucho. Con instalación, mientras se mide arma el vigilante de la placa a 90 s y le da un latido cada 20
(`perro.rs`; 2026-12-30, sin probar en la máquina real): lo para al dejar de medir y antes de desmontar. Si `sistema` o `buses` mueren y no vuelven, la máquina se
reinicia. La opción de arranque `medir` pone `medicion.activa = si` una sola vez por imagen (la huella
queda en `/sistema/mediciones/pedida`): si después se apaga, apagada se queda.

Las respuestas y el primer tamaño de la consola van por la misma cola que las teclas. El aplicador espera a que el principal tenga lugar. ([E-288](../errores/E-288.md); 2026-12-23, escrito, sin probar en la máquina real).

`CANAL` con `sesion::SONIDO` da una conexión con [sonido](sonido.md) solo para tocar.
Da a los programas la conexión con [entrada](entrada.md) (`CANAL` con `sesion::ENTRADA`). Al levantar, con el disco montado, le da a `entrada` y a la familia
`thunderbolt` de `buses` dónde guardar lo suyo (2026-12-28, escrito, sin probar).
Da a los programas la conexión con [wifi](wifi.md) (`CANAL` con `sesion::WIFI`) y aplica las
claves `wifi.*`. Lo mismo con los [módems](modem.md) (`sesion::MODEM` y `modem.*`; la de
`CANAL` va sin PIN ni eSIM). `red` al lanzarse solo la reciben `linux.elf` y
`distribuciones.elf`; los demás la piden con el super sudo, como el intérprete para descargar
perfiles eSIM. Al volver `red.direccion` a automática no toca las direcciones fijas de las
redes Wi-Fi ni el punto de acceso compartido.
- Dentro de una máquina virtual le dice a [integracion](integracion.md) quién entra al
  escritorio y le da sus conexiones con `archivos`.

**Gráficas.** El aplicador lleva las claves `grafica.*` al servicio [video](video.md) por una
conexión con mando; con todo de fábrica y sin nada fijado antes no le dice nada.

**Teclado.** Las claves `teclado.*` llegan por el aplicador. Las teclas de la
máquina las cumple un hilo aparte (`teclas.rs`), también con el escritorio
abierto; suspender y apagar, el anfitrión. En la terminal, la ventana de
candidatas es el último renglón. Al pedir nombre, contraseñas o disco no hay
método de entrada.

- Brillo: el de la gráfica si el panel lo tiene; si no, el de `plataforma`; si
  no, `pantalla.brillo` por programa.
- Avión (`radios.avion`): pone en `no` las claves de Wi-Fi, Bluetooth y
  módems, y guarda en `radios.avion_antes` las que había para reponerlas. Al
  reiniciar sigue puesto, porque son claves.
- Apagar pantalla: brillo del panel a 0 (o el mínimo del firmware) hasta la
  siguiente pulsación. Panel táctil: su superficie, por `entrada`. Cámara:
  alterna `camara.permiso` entre `negar` y el anterior. Perfil: rota
  `energia.perfil` y el del firmware.
- Pantalla: rota qué monitores muestran, en `pantalla.monitores`.
- LED de mayúsculas y números: siguen al estado de `teclado`.
- `teclado.dat` se entrega como `PROGRAMA` a configuración, instalador,
  intérprete, escritorio y Linux.
- `buses` se escucha en un hilo (`plataforma_teclas.rs`) que espera sin plazo a
  que se lance; las teclas de ACPI y WMI entran como las de un teclado (las sin
  uso de HID, por la página propia `teclado::especiales::PLACA`). El escritorio
  no las ve: las suyas (lanzador, abrir un programa) se le reenvían
  (`entorno::bloqueo`).

**Bloqueo** (`bloqueo.rs`). La sesión bloqueada la guarda el anfitrión, no el
escritorio. Se bloquea con la tecla o la acción `bloquear`, la orden
`BLOQUEAR` (consola y menú del escritorio), el aviso de
[politica-energia](politica-energia.md), tras `sistema.bloquear_tras` minutos
sin teclado ni ratón (de fábrica 0, nunca) y al suspender
(`sistema.bloquear_al_suspender`, de fábrica `si`). Mientras dura:
- la contraseña la lee él, del teclado; el escritorio solo pinta lo que se le
  dice y, sin escritorio, la pinta la consola;
- a esa sesión no le da programas ni conexiones;
- lo que escriba la consola se guarda sin mostrarse;
- si el escritorio o el programa de la consola terminan, se atiende al abrir: no
  vuelve la consola con la sesión abierta;
- si la cuenta activó entrar con huella, también abre su dedo (2026-12-28,
  escrito, sin compilar ni probar). Es la entrada con huella de
  [usuarios](usuarios.md) con el origen `consola`: los mismos intentos y
  esperas que la contraseña, que sigue valiendo. La sesión que abre solo sirve
  para comprobar y se cierra. La lectura va por una conexión propia; se cancela
  al escribir la contraseña, al dormir y al abrir, y se pide al bloquear, al
  fallar la contraseña, un segundo después de despertar y al teclear si ya no
  había ninguna (venció o no coincidió). Sin haberla activado se pregunta una
  vez por bloqueo (y con Esc) y no se dice nada.
Sin instalación o sin [usuarios](usuarios.md) no hay contraseña y no se bloquea.

Lo que falta: la inactividad no cuenta táctil ni mandos, y un programa que
reproduce no la detiene. Lo que los programas en marcha hacen por sus propias
conexiones sigue mientras está bloqueada. El modo avión no enciende ningún LED.
Sin compilar ni probar.

**Letras** (`letras.rs`, probado en la máquina real (dicho por César el 2026-12-29)): copia en un hilo aparte las letras que trae la
imagen a `/sistema/letras`, saltándose las que ya están ([letras](letras.md)).

## Se toca libremente
Textos de la consola y el orden en que se aplican los grupos de claves.

## No tocar sin revisar
- Bloqueo: la contraseña no sale del anfitrión; nada de la sesión bloqueada se
  muestra ni se abre antes de comprobarla.
- `montar_disco`: solo particiones de tipo `sistema::TIPO_SISTEMA`, de cualquier
  disco; primero las del disco con que se arrancó, USB o interno (lo da `inicio`). Una
  sin terminar no se usa. Al terminar de instalar, solo la que tiene el GUID
  único que dijo el instalador.
- `Sesion::abrir`: la primera conexión con `ancla` y con `configuracion`, y las
  que salen de ella sin identificar, son del sistema.
- `instalar`: la contraseña del dueño se pone al final, cuando lo demás ya
  está; `levantar` la termina de poner si se cortó ahí.

## Dónde tener más cuidado
- Lo que el equipo pide soltar (`soltar.rs`): pide por la conexión `buses` que `sistema` ya tiene otra propia, se suscribe a la familia `plataforma` (aparte de la suscripción de las teclas, de la que no toma nada) y contesta lo que sigue en uso. Con archivos abiertos en un disco USB no se desmonta ninguno; y si alguno de los que habría que desmontar es el disco desde el que arrancó el sistema, se cancela y se dice. Sin ese hilo, ni la base de una Surface Book se separa ni se cambia de gráfica en un MacBook.

- La pantalla se limpia antes de levantar: lo que pueda tardar por el medio dice
  antes qué se espera ([E-282](../errores/E-282.md)).
- `sistema` atiende en un solo hilo: las conexiones con `linux` y
  `distribuciones` se piden sin esperar respuesta (`conectar_sin_esperar`).
- Las claves se borran de la memoria con `entorno::llamar::borrar` y se mandan
  con `pedir_secreto`.
- El instalador escribe la configuración antes de que exista el grupo
  `configuracion`: `instalar` le pone grupo y permisos.
- `salir`, apagar y el fallo de instalar se contestan antes de cerrar nada: el
  que pide todavía espera la respuesta.

## Pruebas
Sección `sistema` de `inicio`: arma las conexiones que recibirá; lo lanza en
modo de prueba (`recibe::PRUEBA`), donde levanta `usuarios`, `ancla` y
`configuracion` en memoria, abre la sesión del dueño, les pregunta algo, corre
`interprete.elf -c` con la sesión entera y termina; y cada mensaje de `entorno`
va y vuelve igual, incluidos los de `linux` y `distribuciones`; y
`distribuciones`, que se lanza al pedirlo ([E-270](../errores/E-270.md)), contesta su catálogo. No toma la consola ni lee ningún disco. La entrada, la
consola, la instalación y el apagado se prueban usando la máquina.
