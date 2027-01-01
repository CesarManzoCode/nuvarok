# Estado actual del kernel

Archivo de estado del trabajo del kernel completo ([D-049](docs/decisiones/D-049.md)).
La lista completa sale de [I-006](docs/investigacion/externa/I-006.md); la
arquitectura y los contratos, de la declaración [nucleo](docs/declaraciones/nucleo.md).

Última actualización: 2026-12-31.

**Nuvarok es el único sistema operativo de la máquina de César desde el 2026-12-31** ([I-143](docs/investigacion/propia/I-143.md)). La fase de reemplazar a Arch está
cerrada y lo que sigue es madurar el proyecto ([D-068](docs/decisiones/D-068.md)).

## Dónde va

Todas las piezas del núcleo están escritas, integradas en `nucleo/src/main.rs`
y compiladas en `imagen/nuvarok.img`. Primera prueba en la máquina real de
César (2026-12-19): el cargador se congeló al salir de los servicios de
arranque (E-006). Segunda prueba: el congelamiento está dentro de
`ExitBootServices`, que no vuelve. Con toda la memoria propia del cargador
pedida como `LoaderData`, la tercera prueba pasó `ExitBootServices` y el núcleo
arrancó, y se detuvo con un fallo de página al copiar el trampolín, cuya página
no estaba en el mapa directo (E-007). La imagen actual entrega esa página como
`DatosArranque`. Cuarta prueba: el núcleo terminó todo el arranque; quedaron
dos fallos: `inicio` arrancaba con TF y DF encendidas y se detuvo con `#DB`
en su primera instrucción (E-008), y el controlador USB 3 `07:00.3` seguía
haciendo DMA del firmware cuando la IOMMU lo bloqueó (E-009). La imagen
actual arranca los hilos con RFLAGS limpias y quita los controladores USB al
firmware antes de encender la IOMMU. Quinta prueba: ya no hubo `#DB` ni
fallo de DMA, e `inicio` corrió sus pruebas; fallaron los contadores de
rendimiento de un hilo (E-011), las trazas (E-012), la creación de hilos de
la biblioteca (E-013) y la elección de un aparato aislado (E-010); la consola
quedó sin dibujar tras `PantallaObtener` (E-014), `RegistroLeer` se mostró
como bytes crudos (E-015) y el resumen quedaba fuera de la pantalla (E-016).
La imagen de entonces corrigió los siete. Sexta prueba: `inicio` terminó
todas sus pruebas y mostró el resumen al final (108 pruebas, 92 bien, 16 con
fallo). Nueve fallos de avisos venían de `AvisoMascara`, que devolvía en `rax`
una máscara con el bit 63 y se leía como error (E-017); cuatro de excepciones,
del tamaño de las propiedades de excepción (E-018); `MemoriaCache` pedía sobre
RAM lo que la memoria declara rechazado (E-019); la contabilidad de `HiloInfo`
contaba solo el tiempo de usuario (E-020). El fallo número 16 no se leyó en la
pantalla. La imagen de entonces corrigió los cuatro. Séptima prueba: 108
pruebas, 107 bien y 1 con fallo; los cuatro arreglos salieron bien. El fallo
fue de la prueba del canal del depurador, que esperaba la segunda
oportunidad en el canal del proceso y no en el depurador, como fija la
declaración de avisos (E-021). La imagen actual corrige la prueba. Octava
prueba: 108 pruebas, 108 bien, 0 con fallo, 0 no soportadas. Con eso, todas las
partes de la lista están hechas y probadas en la máquina real; lo que sigue lo
dice César ([D-049](docs/decisiones/D-049.md)).

Después de la octava prueba (2026-12-19) se agregaron seis piezas, cada una
con su declaración y su sección en `inicio`: el sistema de archivos FAT
(`fat`, I-021), las variables de UEFI (`efi`, I-016), el depurador del núcleo
(`depurador`, I-017, E-022), el servicio de política de energía
(`politica-energia`, I-018), el administrador de aparatos (`administrador`,
con la vigilancia de presencia del núcleo; I-020, E-023, E-024) y el
cargador dinámico con su programa de prueba (`cargador-dinamico`,
`prueba-dinamica`, I-019). Al juntarlas, las tres formas que traían de cargar
un programa y pasarle manijas quedaron en un solo mecanismo (D-017, E-002):
`ProcesoCargar` y `ProcesoDarManija` en el núcleo y `lanzar` en la
biblioteca, con un solo juego de papeles de manija. Todo compila y está en
`imagen/nuvarok.img`. Novena prueba (2026-12-20): 158 pruebas, 158 bien y
0 con fallo. Con eso, todas las piezas, también las seis agregadas, están
hechas y probadas en la máquina real; lo que sigue lo dice César
([D-049](docs/decisiones/D-049.md)).

El 2026-12-20 se agregaron las piezas de la lista de César de ese día, cada
una con su declaración y su sección en `inicio`: pila sombra, volcado de
fallos, registro de seguridad y canarios (`pila-sombra`, `volcado`,
`seguridad`, I-022); errores de PCIe y de memoria (`errores`, `aparatos`,
I-023); ASPM e hibernación (`aspm`, `hibernacion`, `hibernar`, I-024);
árbol de estadísticas y depuración por red o por USB (`estadisticas`,
`depuracion-red`, `puente-depuracion`, I-025, I-030); disco AHCI (`disco`,
I-026); USB 3 con concentradores y HID (`usb`, I-027); red por el Ethernet
RTL8111H y por el celular con RNDIS (`red`, `usb`, I-028, I-031); sonido HD
Audio y HDMI/DP (`sonido`, I-029). Los manejadores que comparten grupo de
aislamiento corren en un mismo proceso (`anfitrion`, I-012). Todo compila y
está en `imagen/nuvarok.img`. Prueba en la máquina real del 2026-12-20, tras
los arreglos E-050 a E-054: 239 pruebas, 238 bien, 0 con fallo y 1 no
soportada (tono en «multimedia0: HDMI (pin 0x03)»: el sensor dice ELD válido
pero la lectura del ELD no trae datos). El sonido queda pausado
([D-051](docs/decisiones/D-051.md)). La red por el celular no se probó: el
celular `04e8:6864` no estaba conectado a ningún puerto USB.

Prueba en la máquina real del 2026-12-21, tras los arreglos E-133 a E-142: 413
pruebas, 409 bien, 1 con fallo y 3 no soportadas (la red real por DNS y por IPv6,
sin enlace en la Ethernet, y el tono por HDMI, pausado). El fallo era de la prueba
de TCP (E-144), y el informe se dio por no guardado aunque sí quedó en la USB
(E-143). La imagen de entonces corrigió los dos. Prueba siguiente, el mismo día: 413
pruebas, 410 bien, 0 con fallo y las mismas 3 no soportadas; el informe quedó
guardado en la USB. Con eso, los puntos 10 a 13 de la lista están hechos y probados
en la máquina real. Lo que no se ha visto es la red contra una red real (la
Ethernet sin enlace) ni la red por el celular.

El 2026-12-21 César ordenó construir los puntos 7, 8, 9, 14, 15 y 16 de la lista y
retomar con ello el video y el sonido ([D-052](docs/decisiones/D-052.md)). Las pruebas
que necesitan un disco de verdad escriben solo en la partición `NUVAROK-PRUEBAS` de la
memoria USB desde la que corre Nuvarok. El respaldo
de memoria del núcleo tuvo una revisión aparte antes de entregarse, que corrigió ocho
errores.

Prueba en la máquina real del 2026-12-22: 563 pruebas, 553 bien, 6 con fallo y 4 no
soportadas. La pantalla quedó en negro desde la sección de video, pero la corrida
terminó y el informe quedó en la USB. Cinco de los fallos son del video (E-192, E-193,
E-194) y el otro era de la prueba de capas (E-196).

Tercera corrida del 2026-12-22: 579 pruebas, 571 bien, 5 con fallo y 3 no soportadas (piden
Ethernet con enlace o IPv6 en el celular). La pantalla se ve, cambia de modo y vuelve, el
sonido por HDMI sale y los tres motores de la gráfica trabajan. Los 5 fallos son de los
trabajos de clientes en la gráfica (E-205, E-206, E-207).

Cuarta corrida del 2026-12-22: 571 pruebas, 566 bien, 2 con fallo y 3 no soportadas (piden
Ethernet con enlace, IPv6 o la conexión compartida del celular). Los trabajos de clientes ya
dibujan y copian. Los 2 fallos son el acceso sin mapa, que colgaba el motor de gráficos
(E-208), y el cómputo, que no volvía después de reiniciarlo (E-209).

Quinta corrida del 2026-12-22: 579 pruebas, 573 bien, 3 con fallo y 3 no soportadas (piden
Ethernet con enlace o IPv6 en el celular). El acceso sin mapa quedó corregido (E-208). Dos de los
fallos son uno solo: el cómputo de la gráfica no vuelve de un reinicio (E-210). El otro era de la
prueba de contadores de rendimiento (E-211).

Sexta corrida del 2026-12-22: 579 pruebas, 573 bien, 3 con fallo y 3 no soportadas (piden
Ethernet con enlace o IPv6 en el celular). Todo el video salió bien: el cómputo vuelve del reinicio
en otra tubería (E-210), y los contadores también. Los 3 fallos son uno solo: el DNS del celular
contestó tarde y la respuesta se tiraba (E-212). La imagen siguiente trae ese arreglo y el de los
reinicios seguidos del cómputo (E-213).

Séptima corrida del 2026-12-22: 579 pruebas, 574 bien, 2 con fallo y 3 no soportadas (piden
Ethernet con enlace o IPv6 en el celular). El DNS del celular quedó corregido (E-212). Los 2 fallos
son uno solo: el cómputo volvió de tres reinicios seguidos y no del cuarto (E-214). La imagen
siguiente trae ese arreglo y el del aviso repetido del USB (E-215).

Octava corrida del 2026-12-22: 579 pruebas, 572 bien, 4 con fallo y 3 no soportadas (piden
Ethernet con enlace o IPv6 en el celular). El aviso repetido del USB quedó corregido (E-215). Tres de
los fallos vienen del cómputo, que no vuelve de todos los reinicios y al quedar trabado colgó a
gráficos (E-216). El otro es el triángulo de un cliente, que no apareció y cuya causa no se conoce
(E-217). La imagen siguiente trae el arreglo del cómputo y una prueba del triángulo que dice lo
necesario para encontrar la causa.

Novena corrida del 2026-12-22: 571 pruebas, 567 bien, 0 con fallo y 4 no soportadas (tres piden
Ethernet con enlace o alguna salida a la red; la otra, la conexión compartida del celular, que esta vez estaba
apagada y que en corridas anteriores del mismo día pasó). El cómputo volvió de los cinco reinicios al
primer intento (E-216) y el triángulo salió en sus 4096 píxeles (E-217; por qué faltó una vez sigue
sin conocerse). Con eso, los puntos 7, 8, 9, 14, 15 y 16 de la lista están hechos y probados en la
máquina real.

Décima corrida del 2026-12-22, la primera con los puntos 17 a 20: 633 pruebas, 629 bien, 0 con fallo y 4 no
soportadas. Tres piden una red que no había (DNS y TCP contra una red real, IPv6 y servidor público): la Ethernet no
tenía enlace, y César no tiene Ethernet por ahora, así que siguen sin comprobarse. La cuarta es la red por el celular:
estaba conectado como `04e8:6860` con la conexión compartida por USB apagada (César olvidó encenderla), así que en esta
corrida no quedó comprobada. Al terminar las pruebas Nuvarok entró al sistema: César lo instaló en la memoria USB y usó
el escritorio. En la USB quedaron la partición `NUVAROK-SISTEMA` (ext4, que Arch monta en solo lectura), su cuenta, el
super sudo definido, la configuración con su guía y la carpeta `asd` que él creó desde el escritorio. Con eso, los
puntos 17 a 20 de la lista están hechos y probados en la máquina real.

Undécima corrida del 2026-12-22, la primera con la personalidad de Linux: 677 pruebas, 650 bien, 24 con fallo y 3 no
soportadas (dos por la Ethernet sin cable y una porque la red del celular no da IPv6). Las causas de los 24 fallos son cinco y están
corregidas en el código: E-265 (18 fallos), E-266 (1), E-267 (1), E-268 (3) y E-270 (1); además E-269, la demora al
reconocer la USB. Falta comprobarlas en la máquina real. Ningún programa de Linux ha corrido todavía en ella. Después de
la corrida César instaló Nuvarok en la USB y empezó a instalar Arch: la descarga quedó en 86 752 890 de 127 777 964
bytes, iguales a los del original; por qué se detuvo no se sabe.

Corrida del 2026-12-23: 696 pruebas, 693 bien, 0 con fallo y 3 no soportadas. Después, al usarlo, César encontró
que Arch no se instalaba por un plazo vencido (E-271), que el escritorio quedaba en negro (E-272), que los mensajes
se encimaban en «nombre:» (E-273) y mensajes en rojo al instalar (E-274, E-275). La imagen actual lleva esos arreglos,
sin probar todavía en la máquina real; del escritorio en negro no está confirmada la causa. Lleva también el
interruptor de las pruebas, apagado ([D-056](docs/decisiones/D-056.md)).

Al volver a instalar Arch con esa imagen, el mismo día, pasó el desempaquetado y venció el plazo en «Ajustando la
distribución» (E-276). Con ese arreglo, el mismo día, Debian quedó instalada, pero ningún programa suyo cargó: `sudo apt
install fastfetch` falló con `ENOENT` (E-277) y los avisos salieron desalineados (E-278). La imagen actual lleva esos dos
arreglos, sin probar todavía en la máquina real.

Lleva además, escrito el 2026-12-23 y sin probar todavía en la máquina real: el sudo normal, que con la contraseña de la
persona es root solo dentro de la distribución ([D-058](docs/decisiones/D-058.md)), y la distribución estrenada y probada desde su instalación
([D-057](docs/decisiones/D-057.md)).

Con esa imagen, el mismo día, César instaló `fastfetch` en Debian y corre: muestra Debian como sistema y el kernel de
Nuvarok (E-277 comprobado). `firefox-esr` no: llegó al 29 % después de mucho tiempo y se quedó ahí, con el ratón trabado
encima de esa terminal (E-279, E-280). La imagen actual lleva los arreglos de los dos, sin probar todavía en la máquina
real.

El 2026-12-23 César dijo que los puntos 21 a 25 de la lista ya están probados. Con eso, la personalidad de Linux está hecha
y probada en la máquina real, y de la lista faltan los puntos 26 y 27.

El 2026-12-23, con Firefox instalado en Debian y recién abierto, la pantalla se congeló y el núcleo se detuvo con un
doble fallo (E-281). El arreglo está en la imagen y en la memoria USB, sin probar todavía en la máquina real.

En el arranque siguiente la pantalla quedó en negro antes de pedir el nombre, mientras se reproducía el diario que dejó ese
doble fallo (E-282). El arreglo está en la imagen y en la memoria USB, sin probar todavía en la máquina real; se probó en
Arch con una copia de esa partición, con cortes de luz simulados y comparando con `e2fsck`. La instalación de César sigue en
la USB como estaba, con su diario pendiente.

El 2026-12-23, en la prueba siguiente, César informó que el escritorio abre, con su terminal y el puntero del ratón. Al
ejecutar `firefox` no apareció su ventana: salió `CanCreateUserNamespace() clone() failure: EPERM` y la terminal quedó
ocupada. Ese aviso venía de que la personalidad negaba los espacios de nombres; en el código de Firefox, con ese fallo
sigue abriendo con menos aislamiento, así que no explica la ventana que falta. La causa no se conoce. La imagen actual
lleva los espacios de usuario, de red y de comunicación, y `Ctrl+T` en la terminal, que dice en qué está cada proceso.
Las dos cosas compilan y no se han probado. Está en la memoria USB: se escribió solo la partición de arranque, y la
instalación de César sigue como estaba.

El 2026-12-23, en la prueba siguiente, César informó que Firefox corrió, que hizo una búsqueda y que todo salió bien. Por qué
no aparecía antes su ventana sigue sin conocerse. Con eso César dio cierre a la fase de la personalidad de Linux (puntos 21
a 25). De la lista faltan el punto 27 y probar los controladores (30 a 41).

2026-12-23: se agregó la medición de rendimiento ([D-059](docs/decisiones/D-059.md)): el núcleo, los servicios, la
personalidad de Linux y el escritorio graban cómo rinden, `inicio` lo guarda en la USB y
[leer-mediciones](docs/declaraciones/leer-mediciones.md) lo ordena. César hizo la primera medición en la máquina real
(1088 s: fastfetch, instalar y usar Geany, Firefox); está en `imagen/mediciones/2026-12-23-antes`, y de ahí sale el sprint de
optimización. Desde el segundo 661 la domina una falla del servicio de archivos ([E-283](docs/errores/E-283.md)), arreglada
después y sin probar todavía en la máquina real.

2026-12-23: sprint de optimización, sin cambiar lo que entra ni lo que sale de cada pieza. Se optimizaron el núcleo (memoria,
turnos, candados, reloj), la biblioteca, el servicio de archivos y sus formatos, el USB, la red, el video, el escritorio y las
aplicaciones, la personalidad de Linux, el cifrado y el arranque; el detalle está en cada declaración. Al leer el código
salieron errores que ya existían, de [E-284](docs/errores/E-284.md) a [E-305](docs/errores/E-305.md), todos arreglados por orden
de César de no dejar ninguno. Compila; ni la optimización ni esos arreglos se han probado en la máquina real. La USB de César
tiene esta imagen, con `medir` encendida y `pruebas` apagada: se escribió solo la partición de arranque, y su instalación sigue
como estaba.

2026-12-23: segunda medición en la máquina real, ya con la optimización (739 s), en `imagen/mediciones/2026-12-23-despues`. César
informó que al principio todo fue lentísimo (hasta completar con Tab), que Firefox tardó muchísimo la primera vez y después abrió
casi al instante, que volvió a salir el aviso de plazo vencido en la lista de programas, y que después de un rato todo era casi al
instante. El procesador estuvo entre 97 y 100 % sin nada que hacer; la espera es de la USB ([E-306](docs/errores/E-306.md)) y el
aviso, de un plazo del escritorio ([E-307](docs/errores/E-307.md)); los dos arreglados después,
sin probar todavía en la máquina real. Lo de E-283 no volvió a pasar: `PuertoEsperar`
bajó de 268 886 896 llamadas a 749 407 y la memoria libre no bajó de 13 760 MiB.

2026-12-23: César ordenó corregir todo lo que hubiera que corregir de esa medición. El servicio de archivos ya no se detiene por la
USB para escribir, para las barreras ni, en ext4, para leer lo que solo se mira; y el menú no espera a las aplicaciones de Linux
(E-306, E-307). Compila; sin probar en la máquina real. La USB de César tiene esta imagen, con `medir` encendida y `pruebas` apagada:
se escribió solo la partición de arranque, y su instalación sigue como estaba.

2026-12-23: tercera medición en la máquina real, con esos arreglos (251 s: Firefox, fastfetch, instalar y usar nano, Geany), en
`imagen/mediciones/2026-12-23-tercera`. Sin registros perdidos; el sistema de archivos de la USB quedó sin errores (`e2fsck -fn`).
Desde que empieza su primer programa hasta su ventana, Firefox tardó 17,8 s en frío (antes 108 s), con la USB leyendo sin parar a
unos 15 MiB/s; la terminal, 0,014 s (antes 5,2 s); Geany, 1,0 s; la lista de aplicaciones de Linux, 15,7 ms (antes 13,6 s).
`apt install nano` tardó 99 s: unos 77 s esperando a la red (0,69 MB; la medición no dice por qué) y 15 s, ya instalado, en los que
`apt` escribió su caché de 47 MB al paso de la USB. Quedan escrituras de más de 0,5 s: 32 de 1842, 42,0 de los 53,7 s de escritura.

El 2026-12-23, con esa medición, César ordenó el cierre de la optimización ([D-059](docs/decisiones/D-059.md)). La imagen optimizada
corrió en la máquina real en la segunda y la tercera medición. Lo que una hoja o una declaración marca «sin probar» es ese caso
concreto, que no se comprobó aparte. De la lista faltaban el punto 27, cerrado el 2026-12-31, y probar los controladores (30 a 41).

Antes del 2026-12-31 Nuvarok estuvo en el SSD de César, junto a Arch: su partición NUVAROK-SISTEMA (128 GiB) y su arranque en la partición EFI del
disco, con su entrada en el menú que sale al encender.

Prueba en la máquina real del 2026-12-29, dicha por César:
- Nuvarok corre desde el SSD, en arranque dual con Arch.
- El WiFi Realtek por USB funciona bien, sin el anclaje de red por USB del celular ([E-444](docs/errores/E-444.md)).
- La orden `actualizar` está probada, muchas veces.
- Desde el navegador se usó Claude y se le envió un archivo (el `PKGBUILD` de `yay`) sin problema.
- Se instalaron git 2.98.0 y Claude Code 2.1.358 y los dos funcionan; Claude Code corrió git sobre el repositorio de Nuvarok.
- Brave ya no se cierra al abrir claude.ai ([E-442](docs/errores/E-442.md), [E-443](docs/errores/E-443.md)).
- Errores y faltantes: Ctrl+Mayús+C no copia en la terminal ([E-445](docs/errores/E-445.md)), la carpeta personal nace sin
  `.bashrc` ([E-446](docs/errores/E-446.md)), systemd no puede comprobar el chroot ([E-447](docs/errores/E-447.md)) y los
  programas de Linux no ven los aparatos de la máquina ([E-448](docs/errores/E-448.md)). Los cuatro arreglos están escritos
  por orden suya (2026-12-29); los tres últimos se comprobaron el 2026-12-31; el de copiar funcionó y volvió a fallar ([E-482](docs/errores/E-482.md)).
- Ajustes suyos del 2026-12-29 ([D-062](docs/decisiones/D-062.md)): `exit`, la orden `escritorio` y las secciones de la ventana
  de aplicaciones y la opción `escritorio.mostrar_terminal` están escritos. La imagen compila con ellos y con los arreglos de E-445 a E-448;
  de eso, solo las secciones están probadas en la máquina real.
- En tres pruebas posteriores del mismo día el WiFi Realtek no completó la conexión ([E-449](docs/errores/E-449.md)). Causa encontrada y
  corregida; en la prueba siguiente, en su máquina, el WiFi pasó (dicho por César el 2026-12-29).
- Una búsqueda de WiFi no vio la red en esa máquina virtual y la siguiente sí; sin causa conocida.
- En QEMU, con procesador AMD y chipset Q35, el núcleo pierde la configuración PCI: `temperatura.rs#leer_smn` escribe los registros
  0x60 y 0x64 de 00:00.0 sin mirar que el puente sea de AMD. Sin corregir; se evita con `-cpu host,vendor=GenuineIntel`.
- En QEMU el teclado USB no llega a la consola y el PS/2 sí; sin causa conocida.
- Las secciones de la ventana de aplicaciones son ahora pestañas ([D-062](docs/decisiones/D-062.md)); probadas en la máquina real y aprobadas por
  César el 2026-12-29.
- `nuvarok actualizar` no mostró respuesta en la tercera de esas pruebas; sin causa conocida.
- El escritorio configurable ([D-063](docs/decisiones/D-063.md)), con los arreglos de [E-450](docs/errores/E-450.md),
  [E-451](docs/errores/E-451.md) y [E-452](docs/errores/E-452.md), está probado en la máquina real: la velocidad ya es usable y no hay
  errores claros; quedan cosas poco fluidas, por pulir (dicho por César el 2026-12-29).

Prueba en la máquina real del 2026-12-30, dicha por César: «resultado muy muy bueno, ahora nada va trabado, todo fluido»; Brave y Claude Code
funcionan de maravilla.
- El escritorio se dibuja con la gráfica ([D-066](docs/decisiones/D-066.md)). Al cambiar de pantalla llegan tarde del 1 al 1,5 % de los
  cuadros; antes, el 54 % ([E-475](docs/errores/E-475.md)).
- La medición guarda varias sesiones sin reemplazar las anteriores ([D-065](docs/decisiones/D-065.md)).
- Nuvarok se compila dentro de sí mismo ([I-141](docs/investigacion/propia/I-141.md)).
- `hollywood` sigue ocupando del 40 al 50 % del procesador. César lo acepta así y se resuelve poco a poco. Medido en 34 s: 1,9 hilos son de sus
  propios programas, igual que antes, casi todo `ccze`; lo que pone Nuvarok bajó de 3,6 hilos a 2, y ahí lo mayor es `archivos` (0,5) y
  `escritorio` (0,3).

Comprobado en la máquina real el 2026-12-31, con Nuvarok como único sistema ([I-143](docs/investigacion/propia/I-143.md)):
- César borró el SSD entero e instaló desde cero: dos particiones, las dos de Nuvarok, y arranca solo.
- Trabaja ahí: pacman, `yay`, Brave, Node, Python y Claude Code, con sus repositorios y datos de vuelta desde el respaldo.
- Quedaron comprobados D-Bus ([E-319](docs/errores/E-319.md)), los archivos iniciales ([E-446](docs/errores/E-446.md)), el proceso 1
  ([E-447](docs/errores/E-447.md)), los aparatos en `/sys` ([E-448](docs/errores/E-448.md)) y la orden `nuvarok` desde la terminal de Linux.
- Error nuevo: no salen la marca ni el modelo del equipo ([E-480](docs/errores/E-480.md)).
- `reboot` y `poweroff` desde `bash` ya funcionan (dicho por César; [E-312](docs/errores/E-312.md)).

Sprint de pruebas ligeras, 2026-12-31 ([I-144](docs/investigacion/propia/I-144.md)): unas 560 comprobaciones; los errores, E-481 a E-489. César dio la luz
verde ese mismo día y E-481 a E-488 están escritos y compilan, sin probar en la máquina real; [E-489](docs/errores/E-489.md) es de Brave. De [E-482](docs/errores/E-482.md) falta
saber por qué Ctrl+Mayús+C no copia en `bash`. También están escritos, sin probar en la máquina real, los avisos de los
programas de Linux, `ss`, `lsattr`, quitar y abrir tramos en ext4, y `sched`, `syscall` y `pagemap`. Después vienen las pruebas de fuego, con programas muy exigentes. Desde ahora se desarrolla en Nuvarok mismo, con una USB de rescate
([D-069](docs/decisiones/D-069.md)). Rust ya está en la instalación nueva; para hacer la imagen faltan los paquetes de LLVM, mtools, btrfs-progs, firmware y letras.

## Hecho

- Lista completa de lo que hace un kernel de uso general: I-006.
- Investigación del arranque y la consola: I-007.
- Investigación del procesador x86_64 en Zen 3: I-008.
- Investigación de la memoria: I-009.
- Investigación de turnos (I-010), comunicación y modo huésped (I-011), aparatos e IOMMU (I-012), energía (I-013), fallos y mediciones (I-014).
- Todas las piezas de la base con su declaración: cargador, procesador, sincronización, memoria (física, del núcleo, objetos, espacios, fallos de página, paginador, presión), relojes, ACPI con intérprete AML, consola, registro, azar, tareas y planificador, objetos y comunicación, avisos y modo huésped, llamadas y su despacho, aparatos con IOMMU, energía, virtualización, fallos, mediciones, carga de programas.
- Biblioteca de usuario y el primer programa `inicio`, que ejercita y muestra en pantalla cada mecanismo.
- Investigación de las piezas agregadas: variables de UEFI (I-016), depuración del núcleo (I-017), política de energía (I-018), cargador dinámico (I-019), administración de aparatos (I-020), FAT (I-021).
- Piezas agregadas el 2026-12-19, probadas en la novena prueba: `fat`, `efi` (variables), `depurador`, `politica-energia`, `administrador`, `cargador-dinamico` y `prueba-dinamica`; mecanismo único de carga (`ProcesoCargar`, `ProcesoDarManija`, `lanzar`).
- Errores registrados de esta etapa: E-003 a E-024.
- Esqueleto: espacio de trabajo de Cargo (`comun`, `arranque`, `nucleo`,
  `usuario/biblioteca`, `usuario/inicio`), guion de enlace del núcleo,
  `construir.sh` (genera `imagen/nuvarok.img`), contrato de arranque
  (`comun/src/arranque.rs`) e interfaz estable de llamadas (`comun/src/llamadas.rs`).

## Falta

Marcado `[ ]` pendiente, `[~]` en curso, `[x]` hecho y documentado.

### 1. Arranque y consola
- [x] Cargador UEFI: archivos, GOP, mapa de memoria, tablas de páginas, posiciones aleatorias, reubicación, salto
- [x] Medición del núcleo y programas en el TPM
- [x] Tipografía propia 8×16 y consola de texto sobre el framebuffer desde el primer instante
- [x] Puerto serie si existe
- [x] Opciones del núcleo
- [x] Servicios de ejecución UEFI (reinicio y apagado de respaldo)

### 2. Procesador
- [x] GDT, TSS con IST, IDT, entradas en ensamblador, excepciones
- [x] `syscall`/`sysret`
- [x] Protecciones (NX, SMEP, SMAP, UMIP, WP) y mitigaciones de Zen 3
- [x] Estado vectorial con XSAVE
- [x] APIC local (x2APIC), IOAPIC, vectores
- [x] TSC, HPET, RTC, reloj monotónico y de pared, temporizadores sin tic
- [x] Contadores de rendimiento (PMU) y registros de depuración

### 3. Memoria
- [x] Mapa físico, asignador buddy con listas por CPU y zonas
- [x] Tablas de páginas, PAT, PCID, TLB shootdown
- [x] Montón del núcleo y zona virtual con pilas con guarda; W^X
- [x] Objetos de memoria, espacios por programa, fallos de página
- [x] Copia al escribir, memoria compartida
- [x] Memoria respaldada por contenidos (paginador de modo usuario)
- [x] Falta de memoria: presión, límites por grupo, reserva de emergencia, recuperación
- [x] Aleatorización de los espacios de usuario

### 4. Turnos
- [x] Investigación (I-010)
- [x] Procesos, hilos, grupos
- [x] Planificador por CPU con clases y prioridades, equilibrio, SMT
- [x] Esperar y despertar, herencia de prioridad
- [x] Futex

### 5. Comunicación
- [x] Investigación (I-011); ajustes aplicados a la interfaz
- [x] Llamadas al kernel y copia segura
- [x] Objetos, señales y manijas
- [x] Canales, puertos, eventos, temporizadores de usuario
- [x] Avisos asíncronos y excepciones a usuario
- [x] Modo huésped
- [x] Depuración de otros procesos

### 6. Aparatos
- [x] Tablas ACPI
- [x] Intérprete AML
- [x] PCI por ECAM, BAR, capacidades
- [x] MSI y MSI-X, interrupciones entregadas a modo usuario
- [x] DMA con fijación de páginas
- [x] IOMMU AMD con remapeo de interrupciones
- [x] Puertos E/S por proceso

### 7. Energía
- [x] Reposo de hilos (MWAIT/estados C)
- [x] Frecuencia según carga (CPPC / estados P)
- [x] Suspender y reanudar (S3)
- [x] Apagar y reiniciar

### 8. Rendimiento
- [x] Contabilidad de tiempo y contadores por CPU
- [x] Barra de mediciones en pantalla
- [x] Trazas del núcleo
- [x] Límites y cuotas por grupo

### 9. Fallos
- [x] Pantalla de fallos completa con cadena de llamadas simbolizada
- [x] Parada de las demás CPU por NMI
- [x] Vigilancia de bloqueos
- [x] Machine check
- [x] Registro persistente entre arranques

### 10. Programas
- [x] Carga del primer programa y paquete de arranque
- [x] Biblioteca de usuario
- [x] Programa `inicio` que ejercita y muestra cada mecanismo
- [x] Mecanismo único de carga y paso de manijas (`ProcesoCargar`, `ProcesoDarManija`, `lanzar`)
- [x] Cargador dinámico de modo usuario y `prueba-dinamica`

### Piezas agregadas el 2026-12-19 (probadas en la novena prueba)
- [x] Sistema de archivos FAT sobre un disco en memoria (`fat`, I-021)
- [x] Variables de UEFI en tiempo de ejecución (`efi`, I-016)
- [x] Depurador del núcleo: monitor mínimo y gdb remoto por el serie (`depurador`, I-017, E-022)
- [x] Política de energía en modo usuario (`politica-energia`, I-018)
- [x] Administrador de aparatos y vigilancia de presencia (`administrador`, `aparatos`, I-020, E-023, E-024)

### Piezas agregadas el 2026-12-20 (probadas en la máquina real el 2026-12-20)
- [x] Árbol de estadísticas del núcleo expuesto a los programas: `EstadisticasListar` y `EstadisticasLeer`, recurso `Estadisticas`, funciones en la biblioteca y sección de pruebas en `inicio` (`estadisticas`, I-025, E-031)
- [x] Manejador del disco SATA/AHCI de modo usuario, con GPT y servicio `disco` (`disco`, I-026); el administrador entrega el almacenamiento; sección de pruebas de solo lectura en `inicio`, probada en la máquina real
- [x] Sonido Intel HD Audio en modo usuario: controladores `1022:15e3` y `1002:1637`, códecs, rutas, PCM y audio HDMI/DP (`sonido`, I-029); probado en la máquina real el 2026-12-22
- [x] Errores de hardware: machine check SMCA, memoria (UMC, ECC) y contadores (`errores`, I-023)
- [x] Errores de PCIe (AER) con `_OSC`, avisos y reinicio del enlace (`aparatos`, I-023)
- [x] Red en modo usuario: manejador del Ethernet Realtek RTL8168/8111, pila IPv4 (ARP, ICMP, UDP, DHCP), servicio con sockets UDP e interfaces externas (`red`, I-028)
- [x] USB 2 y USB 3 en modo usuario: controladores xHCI, concentradores, HID (teclado y ratón) y capa de clases para las que vengan (`usb`, I-027); compilado y probado en `inicio`, falta su primera prueba en la máquina real
- [x] Ahorro de energía de los enlaces PCIe (ASPM) con política elegida desde `politica-energia` (`aspm`, I-024)
- [x] Hibernación (S4): instantánea en el núcleo, formato compartido y restauración en el cargador UEFI; falta el programa que escribe la imagen en el disco (`hibernacion`, I-024)
- [x] Pila sombra del procesador (CET) del núcleo y de los hilos de usuario, con #CP mostrado completo (`pila-sombra`, I-022)
- [x] Registro de eventos de seguridad con lectura y avisos por paquete, y canarios de pila del compilador y al pie de cada pila del núcleo (`seguridad`, I-022)
- [x] Volcado de memoria del fallo del núcleo, entregado a `inicio` en el arranque siguiente (`volcado`, I-022)
- [x] Anfitrión de manejadores: `disco`, `usb`, `red` y `sonido` exponen su servicio como `servir` y los que comparten grupo de aislamiento corren juntos en `anfitrion.elf`, que es el único dueño del grupo; el administrador acepta conexiones del mismo dueño; da a `usb` su conexión con `red` cuando corren juntos (`anfitrion`, I-012, E-045, E-046); probado en la máquina real
- [x] Red por el celular Samsung (RNDIS por USB, `04e8:6864`): clase `rndis` en el servicio `usb` que registra su interfaz en el servicio `red`, y sección de pruebas en `inicio` (DHCP y ping a la puerta de enlace); `usb` recibe su conexión con `red` del anfitrión (si comparten proceso) o de `inicio` (`usb`, `red`, `anfitrion`, `inicio`, I-031, E-042, E-043); probado con el celular el 2026-12-22
- [x] Programa que escribe la imagen de hibernación en la partición GPT de hibernación de Nuvarok y entra a S4, con orden de hibernar por canal para `politica-energia` (`ESTADO_SUSPENSION` = 4, orden `HIBERNADOR`) (`hibernar`, I-024); en la máquina de César no hay partición: sin probar una hibernación real
- [x] Eventos de energía para los manejadores de aparatos: una central por proceso y un oyente por manejador en la biblioteca (`biblioteca`, `energia`); `inicio` da a cada manejador, o al `anfitrion` una sola vez, un recurso de energía (`biblioteca`, `anfitrion`, `inicio`, E-048); compila, sin probar con una suspensión ni una hibernación reales
- [x] `disco` atiende `SUSPENDIENDO` (lleva su caché al medio si se escribió) y `REANUDADO`: comprueba cada controlador AHCI y, si no conserva lo que se le programó, lo vuelve a tomar (reinicio, puertos, lista de comandos y FIS en la memoria de DMA que ya tenía, interrupción nueva, IDENTIFY igual); una orden en vuelo cuando el controlador se reinició no se da por buena y se repite (`disco`, E-048); el núcleo vuelve a encender la decodificación de memoria de las funciones PCI al restaurar una hibernación (`aparatos`)
- [x] `usb` atiende `SUSPENDIENDO` y `REANUDADO`: queda quieto antes de dormir y, al reanudar, comprueba cada xHCI y, si perdió su configuración, lo reinicia, rehace sus anillos y vuelve a enumerar los aparatos (`usb`, E-048); compila, sin probar con una suspensión ni una hibernación reales
- [x] `red` atiende `SUSPENDIENDO` y `REANUDADO`: deja la Ethernet quieta antes de dormir y, al reanudar, comprueba que el chip conserva su configuración y, si no, la retoma (anillos, MAC, interrupción, PHY, enlace caído para que se pida DHCP otra vez) (`red`, E-048); compila, sin probar en la máquina real
- [x] `sonido` atiende `SUSPENDIENDO` y `REANUDADO`: detiene sus flujos y deja quietos los controladores HDA antes de dormir y, al reanudar, comprueba cada controlador y, si el firmware lo reinició, lo vuelve a tomar (CRST, CORB y RIRB, interrupción, códecs, rutas, conversores y flujos); los flujos que no se pueden reponer terminan con su avería completa (`sonido`, E-048); compila, sin probar en la máquina real
- [x] `hibernar` y el anfitrión juntos: `hibernar` deja sin congelar el proceso que de verdad corre el servicio de disco (el `anfitrion`, con `usb` y `red` dentro, en la máquina de César), tomado del reparto de manejadores de `inicio` (`hibernar`, `anfitrion`, `inicio`, E-047)
- [x] Cancelación automática de la imagen de hibernación si el proceso que la preparó termina o cierra su recurso sin terminarla (`hibernacion`, I-024); probada en `inicio` con un hijo y con el recurso
- [x] Depuración del núcleo por red y por USB: transporte del depurador entregado a modo usuario (`DepuracionConectar`, `DepuracionIntercambiar`, recurso `Depuracion`; paradas parciales que solo detienen una CPU, vuelta al serie si el transporte se pierde o el núcleo cae), programa `depuracion-red` con su protocolo de paquetes numerados sobre UDP, herramienta `puente-depuracion` para Arch entre gdb y UDP, y sección de pruebas en `inicio` (`depurador`, `depuracion-red`, `puente-depuracion`, I-030, E-041); compila, sin probar en la máquina real
- [x] Depuración por red solo si el usuario la enciende con la opción de arranque `depuracion_red=<clave>` (el núcleo niega `DepuracionConectar` con `modo_depurador::RED` sin ella y entrega la clave con ella); protocolo versión 2 con cada datagrama autenticado con HMAC-SHA-256 escrito en el proyecto, claves de sesión por sentido y contador con ventana contra repeticiones, igual en `puente-depuracion` (`--clave`, `--clave-archivo`); `depuracion-red` recibe su conexión con `red` como los demás clientes (sirve con `red` dentro del anfitrión); el depurador cambia `rip` siempre con la pila sombra, también al escribir registros desde gdb; sección de `inicio` que comprueba sin la opción que el puerto no se abre (`depurador`, `depuracion-red`, `puente-depuracion`, I-030, E-044, E-049); compila, sin probar en la máquina real

### 11–17. Multiprocesamiento, seguridad, tiempo compartido, programas ajenos, virtualización, observación, interfaz estable
- [x] Arranque de las demás CPU, IPIs, datos por CPU
- [x] RCU
- [x] Generador aleatorio del núcleo
- [x] Página de tiempo compartida
- [x] Virtualización AMD-V
- [x] Interfaz estable versionada (`comun/src/llamadas.rs`)

### Piezas del sistema agregadas el 2026-12-21 (puntos 10 a 13 de la lista; probadas en la máquina real el 2026-12-21)
Cada una con su declaración y su sección en `inicio`; todas las pruebas de
archivos trabajan sobre discos en memoria cargados de imágenes del paquete de
arranque.
- [x] Interfaz general de los sistemas de archivos (`comun`, módulo `archivos`)
- [x] `ext4` (I-033), `btrfs` (I-034, E-065 a E-068), `ntfs` y la herramienta `crear-imagen-ntfs` (I-035, E-070 a E-072)
- [x] Servicio `archivos`: árbol de nombres, montajes, permisos, caché de páginas y de bloques, escritura diferida, revocación (I-036, E-075 a E-077)
- [x] `red`: TCP, IPv6, DNS, bucle local, reenvío y sockets (I-032, I-038, E-055 a E-058, E-085, E-086)
- [x] Servicio `usuarios` (I-037, E-080 a E-082)

### Piezas agregadas el 2026-12-21 (puntos 7, 8, 9, 14, 15 y 16; probadas en la máquina real el 2026-12-22)
Cada una con su declaración y su sección en `inicio`.
- [x] `video`: servicio y base (I-048), BIOS de video (`video-atom`, I-049), datos del monitor (`video-edid`, I-050), motor de pantalla DCN 2.1 (`video-pantalla`, I-051), motor de la gráfica (`video-gpu`, I-052), copias y composición 2D (`video-aceleracion`, I-053), triángulos con sombreadores y trabajos de clientes (`video-dibujo`, I-054). No trae OpenGL ni Vulkan ni decodificación de video por hardware.
- [x] `usb`, `red`: red por el celular revisada contra los descriptores reales del aparato (I-031, E-167 a E-171)
- [x] `sonido`: audio HDMI con los verbos propios de los códecs de AMD y el lado de la gráfica, mezcla, captura, volumen por flujo y cambio de salida (I-029, E-186 a E-190)
- [x] Respaldo de la memoria anónima en el núcleo (`memoria`, I-039) y servicio `respaldo` (I-040)
- [x] `cripto` y `cifrado` (LUKS2 y LUKS1, I-041), `raid` (md 1.x, I-042), `volumenes` (LVM2, I-043) y servicio `capas`, que los junta con el protocolo de `disco` (I-044)
- [x] `hora`: NTPv4, con la hora corregida guardada en el RTC (`RelojParedGuardar`; I-045)
- [x] `maquinas`: plataforma y monitor (I-046), y PCI con aparatos virtio (`virtio`, I-047). Sin BIOS ni UEFI virtual.
- [x] El paquete de arranque admite 56 archivos y `construir.sh` lo comprueba (`arranque`, E-191)

### Piezas agregadas el 2026-12-22 (puntos 17 a 20; probadas en la máquina real el 2026-12-22)
`inicio` enciende los servicios y lanza `sistema`, que lleva la sesión; con la opción `pruebas`, después de correrlas y guardar su informe.
- [x] `entorno`: contratos y clientes que comparten estas piezas
- [x] `nucleo-ancla`: protecciones de la base que se levantan por proceso, registros MSR y secuencias de la consola (E-218)
- [x] `ancla`: super sudo, protecciones y la única escritura en discos, USB e internos: hecho
- [x] `configuracion`: archivos de texto por tema, esquema, guía para la IA y avisos de cambio
- [x] `sistema`: montaje de la instalación, sesiones, consola de texto y aplicación de la configuración
- [x] `teclado`, `interprete` e `instalador`
- [x] `ext4::formatear`, `disco::gpt::TablaGpt` y montaje de `archivos` desde un disco
- [x] `dibujo`, `escritorio` y `aplicaciones`

## Lo que falta de Nuvarok completo

Lista dada a César el 2026-12-20, sacada de sus decisiones, de
[I-006](docs/investigacion/externa/I-006.md), de [I-004](docs/investigacion/propia/I-004.md)
y de lo construido. César dice cuáles siguen; los números son los que él usa.
El 2026-12-22 César ordenó corregirla: lo propio de Nuvarok va antes de la personalidad Linux
([D-054](docs/decisiones/D-054.md)), y los puntos 17 a 25 cambiaron de número (los de Linux eran 17 a 20; los propios, 21 a 25).
El gestor de paquetes (antes 24) quedó en la personalidad Linux, porque los gestores son programas de Linux.

Marcado `[ ]` pendiente, `[~]` escrito sin probar en la máquina real, `[x]` hecho y probado, `[p]` pausado.

**Kernel**
- [x] 1. Pila sombra (CET), volcado de memoria al fallar, registro de eventos de seguridad y canarios de pila.
- [x] 2. Atender los errores de PCIe (AER) y de memoria (EDAC).
- [x] 3. Ahorro de energía de los enlaces PCIe (ASPM) e hibernar (S4).
- [x] 4. Árbol de estadísticas del kernel y depuración por red o USB.

**Manejadores de aparatos (modo usuario)**
- [x] 5. Disco (SATA/AHCI).
- [x] 6. USB 3 (xHCI) con concentradores, teclado y ratón (HID).
- [x] 7. Video Radeon, modos de pantalla y aceleración ([D-052](docs/decisiones/D-052.md)). Probado en la máquina real el 2026-12-22.
- [x] 8. Red: el celular por USB (RNDIS) y el Ethernet Realtek RTL8111H ([D-041](docs/decisiones/D-041.md)); el Ethernet, probado sin cable; el celular, probado en la máquina real el 2026-12-22.
- [x] 9. Sonido: HD Audio y audio por HDMI/DP ([D-052](docs/decisiones/D-052.md)): salida analógica, audio HDMI, mezcla y captura probados en la máquina real el 2026-12-22.

**Piezas del sistema ([D-030](docs/decisiones/D-030.md))**
- [x] 10. Sistemas de archivos del disco (ext4, Btrfs, NTFS), caché de páginas y escritura diferida: interfaz general `comun::archivos`; formatos `ext4` (I-033), `btrfs` (I-034) y `ntfs` con su formateador (I-035), y `fat` adaptado; caché de páginas, caché de bloques y escritura diferida en el servicio `archivos` (I-036). Probado en la máquina real el 2026-12-21.
- [x] 11. Árbol de nombres, montajes y permisos de archivos: servicio `archivos` con espacios de nombres, montajes (de solo lectura, enlazados, apilados, doble montaje rechazado), permisos por la credencial de cada conexión, revocación y archivos mapeados con el paginador (I-036). Probado en la máquina real el 2026-12-21.
- [x] 12. Pila de red TCP/IP y sockets: en `red`, TCP (CUBIC, SACK, RACK/TLP, ECN, PLPMTUD), IPv4 con fragmentos, IPv6 (SLAAC, NDP, DHCPv6, MLDv2), bucle local, DNS con caché compartida, reenvío y sockets TCP y UDP de ambas familias (I-032, I-038). Probado en la máquina real el 2026-12-21.
- [x] 13. Usuarios y permisos: servicio `usuarios` con base de usuarios y grupos guardada por `archivos`, contraseñas Argon2id, sesiones que dan la conexión de `archivos` con su credencial, cambio de usuario y derechos con nombre (I-037). Probado en la máquina real el 2026-12-21.
- [x] 14. Política de memoria de respaldo e intercambio. Probado en la máquina real el 2026-12-22.
- [x] 15. Cifrado de disco, RAID/LVM y sincronización de hora por red. Probado en la máquina real el 2026-12-22.
- [x] 16. Virtualización de aparatos para máquinas virtuales. Probado en la máquina real el 2026-12-22.

**Lo propio de Nuvarok (sin nada que dependa de Linux, [D-054](docs/decisiones/D-054.md))**
- [x] 17. Ancla de seguridad y super sudo, definido al instalar ([D-008](docs/decisiones/D-008.md), [D-032](docs/decisiones/D-032.md)). Servicio `ancla`, protecciones de la base en el núcleo (`nucleo-ancla`) y orden `super-sudo`. Probado en la máquina real el 2026-12-22.
- [x] 18. Configuración en texto en un solo lugar, documentada para la IA y aplicada sin reconstruir ([D-033](docs/decisiones/D-033.md)). Servicio `configuracion`: un archivo por tema en `/sistema/configuracion/` y `~/.config/nuvarok/`, y su guía ([D-063](docs/decisiones/D-063.md)). Probado en la máquina real el 2026-12-22.
- [x] 19. Instalación que pregunta "nada" o "lo básico" ([D-025](docs/decisiones/D-025.md)). `instalador`, `interprete`, `teclado`, formateo ext4 y FAT32 y tabla GPT. Deja elegir el disco, USB o interno, y pone en él su propio arranque, junto a lo que ya tenga; `actualizar` pone otra versión: hecho. Preguntar, crear la partición de sistema y entrar, probado en la máquina real el 2026-12-22 sobre la memoria USB; `actualizar`, probado (dicho por César el 2026-12-29); instalar en el disco interno entero y arrancar de él, el 2026-12-31.
- [x] 20. Escritorio con ventanas y ratón ([D-015](docs/decisiones/D-015.md), [D-019](docs/decisiones/D-019.md)). `escritorio`, `dibujo` y `aplicaciones` (terminal, archivos, editor y monitor). Probado en la máquina real el 2026-12-22.

**Personalidad Linux ([D-016](docs/decisiones/D-016.md), [D-022](docs/decisiones/D-022.md), [D-031](docs/decisiones/D-031.md))**
- [x] 21. Llamadas al sistema de Linux atendidas por la personalidad. Escrito 2026-12-22: `usuario/linux` (`linux.elf`), una por sesión ([linux](docs/declaraciones/linux.md)); identidad, límites, tiempo y vDSO ([linux-sistema](docs/declaraciones/linux-sistema.md)), archivos ([linux-archivos](docs/declaraciones/linux-archivos.md), [linux-virtuales](docs/declaraciones/linux-virtuales.md)) y sockets ([linux-red](docs/declaraciones/linux-red.md)). Probado en la máquina real, dicho por César el 2026-12-23. Landlock ([E-308](docs/errores/E-308.md)): escrito el 2026-12-23, sin probar en la máquina real. `sudo` y `su` desde programas de Linux ([E-309](docs/errores/E-309.md)) y la terminal de Linux con la orden `nuvarok` ([D-060](docs/decisiones/D-060.md)): escrito el 2026-12-24; `sudo` desde `makepkg`, probado en la máquina real por César el 2026-12-24; la orden `nuvarok`, el 2026-12-31; `su`, sin probar. Enlazar en una carpeta con barra final ([E-310](docs/errores/E-310.md)): escrito el 2026-12-24; yay instalado y corriendo en la máquina real, dicho por César el 2026-12-24. El rechazo reservado al dueño, que necesita `fakeroot` ([E-311](docs/errores/E-311.md)), y `reboot`, `poweroff`, `halt` y `shutdown` ([E-312](docs/errores/E-312.md)): escrito el 2026-12-24, sin probar en la máquina real; Brave se instala en la máquina real, dicho por César el 2026-12-24. El espacio de procesos, que Brave necesita para abrir ([E-313](docs/errores/E-313.md)): Brave abre y navega en la máquina real, dicho por César el 2026-12-24. Los demás espacios de nombres, con `setns`, propagación de montajes y `pivot_root` ([E-314](docs/errores/E-314.md)): escrito el 2026-12-24, sin probar en la máquina real. Los avisos de Brave en la terminal: señales tras `exec` ([E-315](docs/errores/E-315.md)), filtros de sockets ([E-316](docs/errores/E-316.md)), Yama ([E-317](docs/errores/E-317.md)), refrescos parejos ([E-318](docs/errores/E-318.md)) y D-Bus ([E-319](docs/errores/E-319.md)): escrito el 2026-12-24, sin probar en la máquina real.
- [x] 22. Señales, fork/exec, grupos y sesiones de procesos, terminales (tty/pty), tuberías, epoll y eventfd. Escrito 2026-12-22: [linux-senales](docs/declaraciones/linux-senales.md), [linux-procesos](docs/declaraciones/linux-procesos.md), [linux-terminal](docs/declaraciones/linux-terminal.md) y [linux-eventos](docs/declaraciones/linux-eventos.md). Probado en la máquina real, dicho por César el 2026-12-23.
- [x] 23. Que los programas de Linux corran tal cual. Los corre quien elige esa personalidad al principio ([D-055](docs/decisiones/D-055.md)). Escrito 2026-12-22: carga de ELF y guiones, enlazador dinámico de la distribución, Wayland, X11 y sonido ([linux-pantalla](docs/declaraciones/linux-pantalla.md)); se lanzan desde el intérprete, el lanzador y el escritorio. Probado en la máquina real, dicho por César el 2026-12-23.
- [x] 24. Elección y descarga del gestor de paquetes (pacman), y varios gestores con su guarda de super sudo ([D-028](docs/decisiones/D-028.md), [D-034](docs/decisiones/D-034.md)). Escrito 2026-12-22: `usuario/distribuciones` ([distribuciones](docs/declaraciones/distribuciones.md)) descarga el elegido y comprueba sus firmas (`paquetes`); más de uno pide super sudo (protección `ancla.gestores`). Probado en la máquina real, dicho por César el 2026-12-23.
- [x] 25. Paquetes de varias distribuciones, cada una con su espacio ([D-044](docs/decisiones/D-044.md)). Escrito 2026-12-22: Arch (pacman), Debian (apt) y Fedora (dnf), cada una en `/linux/<id>/` (I-056). Probado en la máquina real, dicho por César el 2026-12-23.

**Para usarlo como su sistema**
- [x] 26. Correr dentro de Nuvarok lo necesario para construirlo desde adentro (I-004). Probado en la máquina real el 2026-12-30: ahí se construyó
  su propia imagen ([I-141](docs/investigacion/propia/I-141.md)).
- [x] 27. Reemplazar a Arch por completo en su máquina ([D-013](docs/decisiones/D-013.md)). Hecho el 2026-12-31
  ([D-068](docs/decisiones/D-068.md), [I-143](docs/investigacion/propia/I-143.md)).

**Controladores para cualquier hardware x86-64 ([D-061](docs/decisiones/D-061.md))**

César ordenó estos doce bloques el 2026-12-25. Cada familia de chips va por separado; se marca al cerrar cada parte.

- [~] 30. Base para cualquier máquina
  - [~] Elección automática por identificador, clase o ACPI, y carga bajo demanda con firmware comprimido ([controlador](docs/declaraciones/controlador.md), [catalogo](docs/declaraciones/catalogo.md)); el RTL8168 ya es módulo
  - [~] Conexión en caliente: ranuras PCIe, expulsión y funciones nuevas que se entregan; con Resizable BAR y SR-IOV; falta EDR ([aparatos](docs/declaraciones/aparatos.md))
  - [~] IOMMU Intel VT-d con remapeo de interrupciones ([iommu](docs/declaraciones/iommu.md))
  - [~] Virtualización Intel VT-x con EPT; falta APICv ([virtualizacion](docs/declaraciones/virtualizacion.md))
  - [~] Procesadores Intel y AMD de todas las generaciones: detección, mitigaciones, microcódigo, machine check; falta retpoline, Safe RET e ITS, AMX, ERST y EINJ, y más de 256 procesadores ([cpu](docs/declaraciones/cpu.md))
  - [~] Reposo y frecuencia (HWP, CPPC, estados P), contadores, núcleos híbridos, varios zócalos y NUMA; falta PEBS, IBS, LBR y desborde de contadores, estados P de K8, y procesadores y memoria en caliente ([energia](docs/declaraciones/energia.md), [medicion](docs/declaraciones/medicion.md))
  - [~] Controlador embebido, aparatos ACPI, GPIO y suspensión moderna (S0ix)
- [~] 31. Buses
  - [~] USB: EHCI; falta el arreglo del PLL de AMD y el de SB700 ([ctl-usb-ehci](docs/declaraciones/ctl-usb-ehci.md))
  - [~] USB: OHCI; faltan los arreglos de SB700/SB800, NSC, OPTi ([ctl-usb-ohci](docs/declaraciones/ctl-usb-ohci.md))
  - [~] USB: UHCI ([ctl-usb-uhci](docs/declaraciones/ctl-usb-uhci.md))
  - [~] USB: particularidades de xHCI por fabricante; faltan algunas de Intel, AMD y Renesas ([usb](docs/declaraciones/usb.md))
  - [~] USB-C: UCSI, Power Delivery y controladores de puerto; falta ANX74xx (sin documentación de sus registros) ([usbc](docs/declaraciones/usbc.md))
  - [~] USB4 y Thunderbolt 3, 4 y 5 con túneles; los permisos se recuerdan al apagar ([usb4](docs/declaraciones/usb4.md))
  - [~] I2C y SMBus de Intel y AMD, y SMBus de NVIDIA, SiS y VIA; falta AMD ASF ([controladores-i2c](docs/declaraciones/controladores-i2c.md))
  - [~] SPI de Intel y AMD ([controladores-spi](docs/declaraciones/controladores-spi.md))
  - [~] GPIO de Intel y AMD ([controladores-gpio](docs/declaraciones/controladores-gpio.md))
  - [~] I3C ([controladores-i3c](docs/declaraciones/controladores-i3c.md))
- [~] 32. Almacenamiento
  - [~] Interfaz común y AHCI de cualquier fabricante, con FBS ([disco](docs/declaraciones/disco.md), [ctl-almacenamiento-ahci](docs/declaraciones/ctl-almacenamiento-ahci.md))
  - [~] NVMe; faltan multipath, ZNS y CMB/PMR ([nvme](docs/declaraciones/nvme.md), [ctl-almacenamiento-nvme](docs/declaraciones/ctl-almacenamiento-nvme.md))
  - [~] IDE/PATA y SATA de otros fabricantes ([ide](docs/declaraciones/ctl-almacenamiento-ide.md), [sata-propia](docs/declaraciones/ctl-almacenamiento-sata-propia.md)), también en modo compatible
  - [~] SD, eMMC y SDIO por SDHCI y lectores Realtek y Alcor; falta UHS-II ([sdmmc](docs/declaraciones/sdmmc.md))
  - [~] Lectores Realtek por PCI y USB ([rtsx-pci](docs/declaraciones/ctl-almacenamiento-rtsx-pci.md), [rtsx-usb](docs/declaraciones/ctl-almacenamiento-rtsx-usb.md))
  - [~] UFS por PCI ([ufs](docs/declaraciones/ctl-almacenamiento-ufs.md)) y por ACPI
  - [~] USB con UAS y Bulk-Only ([uas](docs/declaraciones/ctl-almacenamiento-usb-uas.md), [masa](docs/declaraciones/ctl-almacenamiento-usb-masa.md))
  - [~] Broadcom/LSI MPT y MPI3 ([lsi](docs/declaraciones/lsi.md))
  - [~] Broadcom/LSI MegaRAID; la vía rápida de los volúmenes está escrita y apagada hasta probarla en una tarjeta real, y falta administrar volúmenes ([ctl-almacenamiento-megaraid](docs/declaraciones/ctl-almacenamiento-megaraid.md))
  - [~] Microchip/Adaptec ([aacraid](docs/declaraciones/ctl-almacenamiento-aacraid.md), [smartpqi](docs/declaraciones/ctl-almacenamiento-smartpqi.md), [pm80xx](docs/declaraciones/ctl-almacenamiento-pm80xx.md))
  - [~] HPE Smart Array ([hpsa](docs/declaraciones/ctl-almacenamiento-hpsa.md), [smartpqi](docs/declaraciones/ctl-almacenamiento-smartpqi.md))
  - [~] Intel VMD ([intel-vmd](docs/declaraciones/ctl-almacenamiento-intel-vmd.md)), NVMe de RST en AHCI y RAID del firmware IMSM, DDF y Promise, también RAID 1, 5 y 10 con escritura y reconstrucción ([raid](docs/declaraciones/raid.md))
  - [~] Unidades ópticas con ISO 9660 y UDF ([optica](docs/declaraciones/optica.md)), en la consola y el escritorio, con sesión entera y CD-TEXT
  - [~] Cintas y cambiadores ([cinta](docs/declaraciones/cinta.md)), con sus órdenes de consola
- [~] 33. Red por cable
  - [~] Interfaz común y Realtek 8168 ([controlador](docs/declaraciones/controlador.md))
  - [~] Intel e1000, e1000e, I219; falta CE4100 y el ahorro ULP al suspender ([intel-gbe](docs/declaraciones/intel-gbe.md))
  - [~] Intel igb, igc (I210, I225, I226); falta PTP y SR-IOV ([intel-gbe](docs/declaraciones/intel-gbe.md))
  - [~] Intel ixgbe y sus funciones virtuales; faltan los QSFP y la fibra integrada del X553 y ajustar el PHY externo de X552/X553 ([ctl-red-ixgbe](docs/declaraciones/ctl-red-ixgbe.md), [ctl-red-ixgbevf](docs/declaraciones/ctl-red-ixgbevf.md))
  - [~] Intel i40e e ice (E810) y sus funciones virtuales; falta elegir FEC y pausas ([ctl-red-i40e](docs/declaraciones/ctl-red-i40e.md), [ctl-red-ice](docs/declaraciones/ctl-red-ice.md), [ctl-red-iavf](docs/declaraciones/ctl-red-iavf.md))
  - [~] Realtek 8139 ([ctl-red-rtl8139](docs/declaraciones/ctl-red-rtl8139.md))
  - [~] Realtek 8125, 8126 y 8127; faltan las de fibra ([ctl-red-rtl8125](docs/declaraciones/ctl-red-rtl8125.md))
  - [~] Broadcom tg3; falta TSO en los chips más antiguos ([ctl-red-tg3](docs/declaraciones/ctl-red-tg3.md))
  - [~] Broadcom bnx2 ([ctl-red-bnx2](docs/declaraciones/ctl-red-bnx2.md))
  - [~] Broadcom bnx2x; faltan puerto partido, funciones virtuales, LRO y DCBX ([ctl-red-bnx2x](docs/declaraciones/ctl-red-bnx2x.md))
  - [~] Broadcom bnxt; faltan LRO y las funciones virtuales desde la física ([ctl-red-bnxt](docs/declaraciones/ctl-red-bnxt.md))
  - [~] Qualcomm Atheros; falta leer la MAC de la flash en L1, L2 y L1E, y VLAN y RSS en alx ([ctl-red-atl1](docs/declaraciones/ctl-red-atl1.md), [ctl-red-atl1c](docs/declaraciones/ctl-red-atl1c.md), [ctl-red-alx](docs/declaraciones/ctl-red-alx.md))
  - [~] Marvell y Aquantia; faltan las Genesis, el segundo puerto de las dobles y el despertar por red con firmware 1.x ([ctl-red-skge](docs/declaraciones/ctl-red-skge.md), [ctl-red-sky2](docs/declaraciones/ctl-red-sky2.md), [ctl-red-atlantic](docs/declaraciones/ctl-red-atlantic.md))
  - [~] NVIDIA Mellanox ConnectX-2 a 8 y BlueField; faltan los puertos InfiniBand ([mlx4](docs/declaraciones/ctl-red-mlx4.md), [mlx5](docs/declaraciones/ctl-red-mlx5.md))
  - [~] Amazon ENA ([ctl-red-ena](docs/declaraciones/ctl-red-ena.md))
  - [~] Google gVNIC; falta el formato DQO-QPL ([ctl-red-gve](docs/declaraciones/ctl-red-gve.md))
  - [~] USB: Realtek RTL815x ([usb-realtek](docs/declaraciones/ctl-red-usb-realtek.md))
  - [~] USB: ASIX, SMSC, Davicom, MosChip y Aquantia ([usb-asix](docs/declaraciones/ctl-red-usb-asix.md), [usb-otros](docs/declaraciones/ctl-red-usb-otros.md))
  - [~] USB: CDC-ECM, CDC-NCM, EEM y RNDIS ([usb-cdc](docs/declaraciones/ctl-red-usb-cdc.md)); MBIM va con los módems
  - [~] Anclaje de Android ([usb](docs/declaraciones/usb.md)) y de iPhone ([usb-iphone](docs/declaraciones/ctl-red-usb-iphone.md)); el iPhone recuerda la confianza
  - [~] Módems 4G y 5G por USB y PCIe, con APN, PIN y eSIM; falta el XMM sin firmware grabado ([modem](docs/declaraciones/modem.md))
- [~] 34. Wifi
  - [~] Pila 802.11 y servicio; faltan WPS, Wi-Fi Direct y Passpoint ([wifi](docs/declaraciones/wifi.md), [wifi-80211](docs/declaraciones/wifi-80211.md))
  - [~] Seguridad WEP, WPA, WPA2, WPA3 y 802.1X ([wifi-seguridad](docs/declaraciones/wifi-seguridad.md))
  - [~] Punto de acceso con DHCP y NAT IPv4, y monitor ([wifi](docs/declaraciones/wifi.md))
  - [~] Intel, de la serie 1000 al BE211, con los límites de potencia de cada equipo y despertar por la red ([intel](docs/declaraciones/ctl-wifi-intel.md), [intel-dvm](docs/declaraciones/ctl-wifi-intel-dvm.md))
  - [~] Realtek PCIe a/b/g/n, ac, ax y be: 8922A con dos enlaces y 160 MHz, y 8922D con uno y 80 MHz ([realtek-ax](docs/declaraciones/ctl-wifi-realtek-ax.md), [realtek-ac](docs/declaraciones/ctl-wifi-realtek-ac.md), [realtek-n-pcie](docs/declaraciones/ctl-wifi-realtek-n-pcie.md), [realtek-g](docs/declaraciones/ctl-wifi-realtek-g.md))
  - [~] Realtek USB a/b/g/n, ac, ax y be con el 8922A ([realtek-ax](docs/declaraciones/ctl-wifi-realtek-ax.md), [realtek-ac](docs/declaraciones/ctl-wifi-realtek-ac.md), [realtek-n-usb](docs/declaraciones/ctl-wifi-realtek-n-usb.md), [realtek-g](docs/declaraciones/ctl-wifi-realtek-g.md))
  - [~] Realtek SDIO: 8723BS, 8852AS, 8852BS y 8851BS; faltan el 8189ES/FS, el 8852BT, el 8852C y el 8922, sin fuente o firmware públicos ([realtek-ax](docs/declaraciones/ctl-wifi-realtek-ax.md), [realtek-n-sdio](docs/declaraciones/ctl-wifi-realtek-n-sdio.md))
  - [~] Qualcomm Atheros: ath5k, ath9k y sus USB, ath6kl, ath10k, ath11k y ath12k con 802.11be ([ath5k](docs/declaraciones/ctl-wifi-ath5k.md), [ath9k](docs/declaraciones/ctl-wifi-ath9k.md), [ath9k-htc](docs/declaraciones/ctl-wifi-ath9k-htc.md), [carl9170](docs/declaraciones/ctl-wifi-carl9170.md), [ath6kl](docs/declaraciones/ctl-wifi-ath6kl.md), [ath10k](docs/declaraciones/ctl-wifi-ath10k.md), [ath11k](docs/declaraciones/ctl-wifi-ath11k.md), [ath12k](docs/declaraciones/ctl-wifi-ath12k.md))
  - [~] MediaTek: MT7601U, MT76x0 a MT7650, MT7603, MT7611 a MT7663, MT7915/7916, MT7921/7922/7902/7925/7927 y MT7990/7992/7996, con ax, be, potencia por región, ahorro y radares sin probar con pulsos reales; falta el MT7928, sin firmware publicado ([mt7601u](docs/declaraciones/ctl-wifi-mt7601u.md), [mt76x](docs/declaraciones/ctl-wifi-mt76x.md), [mt7915](docs/declaraciones/ctl-wifi-mt7915.md), [mt792x](docs/declaraciones/ctl-wifi-mt792x.md))
  - [~] Ralink RT2400 a RT5592 y RT3593 por PCI y USB ([ralink](docs/declaraciones/ctl-wifi-ralink.md))
  - [~] Broadcom FullMAC (PCIe, USB y SDIO), SoftMAC de tipo G, N, LCN, LP y HT, y Marvell ([fmac](docs/declaraciones/ctl-wifi-broadcom-fmac.md), [smac](docs/declaraciones/ctl-wifi-broadcom-smac.md), [marvell](docs/declaraciones/ctl-wifi-marvell.md))
  - [~] Conectar, guardar y olvidar desde configuración, consola y escritorio ([wifi](docs/declaraciones/wifi.md))
- [~] 35. Bluetooth
  - [~] Transportes USB, UART, SDIO y PCIe de Intel ([bluetooth-transporte](docs/declaraciones/bluetooth-transporte.md), [ctl-bluetooth-usb](docs/declaraciones/ctl-bluetooth-usb.md))
  - [~] Firmware Intel ([ctl-bluetooth-intel](docs/declaraciones/ctl-bluetooth-intel.md))
  - [~] Firmware Realtek ([ctl-bluetooth-realtek](docs/declaraciones/ctl-bluetooth-realtek.md))
  - [~] Firmware MediaTek ([ctl-bluetooth-mediatek](docs/declaraciones/ctl-bluetooth-mediatek.md))
  - [~] Firmware Qualcomm ([ctl-bluetooth-qualcomm](docs/declaraciones/ctl-bluetooth-qualcomm.md))
  - [~] Firmware Broadcom ([ctl-bluetooth-broadcom](docs/declaraciones/ctl-bluetooth-broadcom.md))
  - [~] L2CAP, SDP y SMP, con RFCOMM; faltan EATT y OOB ([bluetooth-pila](docs/declaraciones/bluetooth-pila.md), [bluetooth](docs/declaraciones/bluetooth.md))
  - [~] GATT, con su caché ([bluetooth-pila](docs/declaraciones/bluetooth-pila.md))
  - [~] HID clásico y de bajo consumo ([entrada-bluetooth](docs/declaraciones/ctl-entrada-bluetooth.md))
  - [~] A2DP y AVRCP con SBC; faltan los datos de la canción ([sonido-bluetooth](docs/declaraciones/ctl-sonido-bluetooth.md))
  - [~] HFP y HSP ([sonido-bluetooth](docs/declaraciones/ctl-sonido-bluetooth.md))
  - [~] LE Audio con LC3 y Auracast; faltan los perfiles de medios y de llamada ([bluetooth](docs/declaraciones/bluetooth.md))
  - [~] Transferencia de archivos, contactos y mensajes; faltan enviar y los avisos de mensajes ([bluetooth](docs/declaraciones/bluetooth.md))
  - [~] Red por Bluetooth (PAN) ([bluetooth](docs/declaraciones/bluetooth.md))
- [~] 36. Video
  - [~] Interfaz común y Cezanne ([video](docs/declaraciones/video.md), [ctl-video-amdgpu](docs/declaraciones/ctl-video-amdgpu.md))
  - [~] AMD GCN: pantalla, dibujo, UVD, VCE y energía, con los relojes por SMC; falta el SMC de Vega M ([radeon-gcn](docs/declaraciones/ctl-video-radeon-gcn.md))
  - [~] AMD Vega: motores, pantalla, dibujo, video y energía ([ctl-video-amdgpu](docs/declaraciones/ctl-video-amdgpu.md), [motores](docs/declaraciones/video-motores.md))
  - [~] AMD RDNA 1 a 4: motores, pantalla, dibujo, video y energía ([ctl-video-amdgpu](docs/declaraciones/ctl-video-amdgpu.md), [motores](docs/declaraciones/video-motores.md))
  - [~] Intel generaciones 4 a 8: pantalla, dibujo, decodificación, codificación H.264 y energía ([ctl-video-intel-gen4](docs/declaraciones/ctl-video-intel-gen4.md))
  - [~] Intel generaciones 9 a 12: pantalla, dibujo y energía ([intel-gen9](docs/declaraciones/ctl-video-intel-gen9.md), [intel-graficas](docs/declaraciones/intel-graficas.md))
  - [~] Intel Xe, Arc y Xe2: pantalla, dibujo y energía ([intel-xe](docs/declaraciones/ctl-video-intel-xe.md), [intel-graficas](docs/declaraciones/intel-graficas.md))
  - [~] NVIDIA Kepler, Maxwell, Pascal y Volta, con escalado, matriz de color, YCbCr 4:4:4 por DisplayPort y HDR en Volta; faltan el dibujo por el motor 3D (hoy va por cómputo, más lento), el reloj de memoria, la frecuencia variable y el color profundo RGB por HDMI ([nvidia-clasica](docs/declaraciones/ctl-video-nvidia-clasica.md))
  - [~] NVIDIA Turing en adelante con GSP, con DSC, HDMI FRL desde Ampere y frecuencia variable por HDMI y MST; faltan DSC por MST y los ajustes de consumo y ventiladores, que NVIDIA no publica; Volta va con las anteriores ([nvidia-gsp](docs/declaraciones/ctl-video-nvidia-gsp.md))
  - [~] DisplayPort MST, eDP, brillo, frecuencia variable, HDR e YCbCr en AMD; falta 4:2:0 en las de DCN 3.0 en adelante ([pantalla](docs/declaraciones/video-pantalla.md))
  - [~] Decodificación AMD (H.264, HEVC, VP9, AV1, JPEG) y codificación H.264, HEVC y AV1 ([ctl-video-amdgpu](docs/declaraciones/ctl-video-amdgpu.md))
  - [~] Decodificación Intel (H.264, HEVC, VP9, VP8, MPEG-2, JPEG, AV1) y codificación H.264, HEVC desde gen 12, VP9 en gen 12, DG1, DG2, Meteor, Arrow y Panther Lake, y AV1 desde DG2 ([intel-graficas](docs/declaraciones/intel-graficas.md))
  - [~] Decodificación H.264 de NVIDIA en Turing, Ampere y Ada; sin fuente pública para codificar, ni firmware distribuido para las anteriores ([nvidia-gsp](docs/declaraciones/ctl-video-nvidia-gsp.md))
  - [~] Varias pantallas y equipos con dos gráficas, con la dedicada sin alimentación por ACPI; falta en las AMD Navi, que van detrás de sus propios puentes ([video](docs/declaraciones/video.md))
  - [~] DisplayLink ([displaylink](docs/declaraciones/ctl-video-displaylink.md))
  - [~] virtio-gpu, QXL, Bochs, VMware, VirtualBox y Hyper-V ([virtio-gpu](docs/declaraciones/ctl-video-virtio-gpu.md), [qxl](docs/declaraciones/ctl-video-qxl.md), [bochs](docs/declaraciones/ctl-video-bochs.md), [vmware-svga](docs/declaraciones/ctl-video-vmware-svga.md), [vbox](docs/declaraciones/ctl-video-vbox.md), [hyperv](docs/declaraciones/ctl-video-hyperv.md))
- [~] 37. Sonido
  - [~] Interfaz común y HD Audio genérico ([sonido](docs/declaraciones/sonido.md), [codec-hda](docs/declaraciones/codec-hda.md), [ctl-sonido-hda](docs/declaraciones/ctl-sonido-hda.md))
  - [~] Realtek ([ctl-sonido-realtek](docs/declaraciones/ctl-sonido-realtek.md))
  - [~] Conexant ([ctl-sonido-conexant](docs/declaraciones/ctl-sonido-conexant.md))
  - [~] Cirrus Logic ([ctl-sonido-cirrus](docs/declaraciones/ctl-sonido-cirrus.md))
  - [~] IDT ([ctl-sonido-idt](docs/declaraciones/ctl-sonido-idt.md))
  - [~] VIA ([ctl-sonido-via](docs/declaraciones/ctl-sonido-via.md))
  - [~] Analog Devices ([ctl-sonido-analog](docs/declaraciones/ctl-sonido-analog.md))
  - [~] Arreglos por modelo de equipo ([codec-hda](docs/declaraciones/codec-hda.md))
  - [~] DSP de Intel (SOF), de Bay Trail en adelante ([ctl-sonido-intel-dsp](docs/declaraciones/ctl-sonido-intel-dsp.md), [sof](docs/declaraciones/sof.md))
  - [~] DSP de AMD (ACP); faltan los altavoces y la clavija por SoundWire de la serie 7 ([ctl-sonido-amd-acp](docs/declaraciones/ctl-sonido-amd-acp.md))
  - [~] SoundWire, micrófonos digitales y amplificadores ([soundwire](docs/declaraciones/soundwire.md), [codecs-soc](docs/declaraciones/codecs-soc.md), [ctl-sonido-codecs](docs/declaraciones/ctl-sonido-codecs.md), [ctl-sonido-cs35l](docs/declaraciones/ctl-sonido-cs35l.md))
  - [~] USB Audio 1, 2, 3 y 4 ([ctl-sonido-usb-audio](docs/declaraciones/ctl-sonido-usb-audio.md))
  - [~] MIDI por USB y serie ([usb-midi](docs/declaraciones/ctl-sonido-usb-midi.md), [midi-serie](docs/declaraciones/ctl-sonido-midi-serie.md))
  - [~] HDMI y DisplayPort de Intel y NVIDIA, con aviso entre gráfica y sonido ([hdmi-intel](docs/declaraciones/ctl-sonido-hdmi-intel.md), [hdmi-nvidia](docs/declaraciones/ctl-sonido-hdmi-nvidia.md))
- [~] 38. Entrada
  - [~] Interfaz común, PS/2, HID, gestos y servicio ([entrada](docs/declaraciones/entrada.md))
  - [~] HID por I2C y Bluetooth ([hid-i2c](docs/declaraciones/ctl-entrada-hid-i2c.md), [bluetooth](docs/declaraciones/ctl-entrada-bluetooth.md))
  - [~] Touchpads de precisión con gestos ([precision](docs/declaraciones/ctl-entrada-precision.md), [entrada](docs/declaraciones/entrada.md))
  - [~] Synaptics por PS/2, SMBus, I²C y HID ([synaptics-rmi](docs/declaraciones/ctl-entrada-synaptics-rmi.md), [ps2](docs/declaraciones/ps2.md))
  - [~] Elan por PS/2, SMBus e I²C ([elan-i2c](docs/declaraciones/ctl-entrada-elan-i2c.md), [ps2](docs/declaraciones/ps2.md))
  - [~] ALPS v1 a v8 ([ps2](docs/declaraciones/ps2.md))
  - [~] Pantallas táctiles y lápices, con las de Surface; faltan los dedos en la Surface Pro X y el modo QuickSPI ([tactil](docs/declaraciones/tactil.md), [ithc](docs/declaraciones/ctl-entrada-ithc.md), [ipts](docs/declaraciones/ctl-entrada-ipts.md))
  - [~] Wacom, Huion y UC-Logic, con las inalámbricas; faltan las Wacom por Bluetooth ([wacom](docs/declaraciones/ctl-entrada-wacom.md), [huion-uclogic](docs/declaraciones/ctl-entrada-huion-uclogic.md))
  - [~] Mandos de Xbox y su adaptador inalámbrico, que pide `xow_dongle.bin`; faltan audio y cifrado de GIP ([xbox](docs/declaraciones/ctl-entrada-xbox.md))
  - [~] Mandos de PlayStation ([playstation](docs/declaraciones/ctl-entrada-playstation.md))
  - [~] Mandos de Nintendo, Steam y genéricos ([nintendo](docs/declaraciones/ctl-entrada-nintendo.md), [steam](docs/declaraciones/ctl-entrada-steam.md), [mandos](docs/declaraciones/ctl-entrada-mandos.md))
  - [~] Volantes; falta la fuerza del T500RS ([volantes](docs/declaraciones/ctl-entrada-volantes.md))
  - [~] Receptores Logitech, con emparejar y desemparejar ([logitech](docs/declaraciones/ctl-entrada-logitech.md))
  - [~] Distribuciones de teclado de todos los idiomas, también para Wayland y X11 ([teclado](docs/declaraciones/teclado.md))
  - [~] Teclas especiales de portátiles, modo avión y bloqueo de la sesión ([sistema](docs/declaraciones/sistema.md), [escritorio](docs/declaraciones/escritorio.md))
- [~] 39. Cámaras, impresión y periféricos
  - [~] UVC, con su ventana, sus permisos y los programas de Linux por V4L2 ([camara](docs/declaraciones/camara.md), [uvc](docs/declaraciones/ctl-camara-uvc.md))
  - [~] MIPI Intel IPU3, IPU6 y IPU7, con enfoque y dos sensores a la vez en IPU6 y IPU7 ([ipu3](docs/declaraciones/ctl-camara-ipu3.md), [ipu6](docs/declaraciones/ctl-camara-ipu6.md), [sensor](docs/declaraciones/ctl-camara-sensor.md), [int3472](docs/declaraciones/ctl-camara-int3472.md))
  - [~] MIPI AMD con ISP 4.1.1 ([isp4](docs/declaraciones/ctl-camara-isp4.md))
  - [~] Impresoras USB, de red y por puerto paralelo (IPP, PCL, PostScript, ESC/POS), con PDF y PostScript dibujados por el sistema; falta la vista previa ([impresion](docs/declaraciones/impresion.md))
  - [~] Escáneres eSCL, WSD y SANE ([impresion](docs/declaraciones/impresion.md))
  - [~] FTDI ([ftdi](docs/declaraciones/ctl-periferico-ftdi.md))
  - [~] CP210x ([cp210x](docs/declaraciones/ctl-periferico-cp210x.md))
  - [~] CH34x ([ch34x](docs/declaraciones/ctl-periferico-ch34x.md))
  - [~] PL2303 ([pl2303](docs/declaraciones/ctl-periferico-pl2303.md))
  - [~] CDC-ACM, puentes USB varios y tarjetas serie PCI ([cdc-acm](docs/declaraciones/ctl-periferico-cdc-acm.md), [serie-varios](docs/declaraciones/ctl-periferico-serie-varios.md), [uart-pci](docs/declaraciones/ctl-periferico-uart-pci.md))
  - [~] Puerto paralelo ([paralelo](docs/declaraciones/ctl-periferico-paralelo.md))
  - [~] Tarjetas inteligentes: lectores, PIV y OpenPGP ([ccid](docs/declaraciones/ctl-periferico-ccid.md))
  - [~] NFC, con emulación de etiquetas ([nfc](docs/declaraciones/ctl-periferico-nfc.md))
  - [~] FIDO2; solo reconoce las llaves de su lista ([fido](docs/declaraciones/ctl-periferico-fido.md))
  - [~] Sintonizadores de TV RTL2832U, Siano y em28xx, con satélite, ATSC, sonido y mando a distancia; faltan otras placas em28xx ([tv-usb](docs/declaraciones/ctl-camara-tv-usb.md))
- [~] 40. Portátiles, sensores y aceleradores
  - [~] Interfaz común, batería, cargador, tapa, brillo, temperatura, ventiladores, luces y perfiles ([plataforma](docs/declaraciones/plataforma.md), [wmi](docs/declaraciones/wmi.md))
  - [~] ASUS ([asus](docs/declaraciones/ctl-plataforma-asus.md))
  - [~] Lenovo, con el cambio de gráfica y la sobremarcha de las Legion; falta el modo «solo integrada automático» ([lenovo-ideapad](docs/declaraciones/ctl-plataforma-lenovo-ideapad.md), [lenovo-thinkpad](docs/declaraciones/ctl-plataforma-lenovo-thinkpad.md), [lenovo-wmi](docs/declaraciones/ctl-plataforma-lenovo-wmi.md))
  - [~] Dell y Alienware; los interruptores de radio, solo en Latitude y Precision ([dell](docs/declaraciones/ctl-plataforma-dell.md), [dell-ddv](docs/declaraciones/ctl-plataforma-dell-ddv.md), [alienware](docs/declaraciones/ctl-plataforma-alienware.md))
  - [~] HP ([hp](docs/declaraciones/ctl-plataforma-hp.md))
  - [~] Acer ([acer](docs/declaraciones/ctl-plataforma-acer.md))
  - [~] MSI ([msi](docs/declaraciones/ctl-plataforma-msi.md), [msi-ec](docs/declaraciones/ctl-plataforma-msi-ec.md))
  - [~] Samsung ([samsung](docs/declaraciones/ctl-plataforma-samsung.md))
  - [~] Toshiba; faltan interruptores de wifi y bluetooth ([toshiba](docs/declaraciones/ctl-plataforma-toshiba.md))
  - [~] Huawei ([huawei](docs/declaraciones/ctl-plataforma-huawei.md))
  - [~] Framework ([framework](docs/declaraciones/ctl-plataforma-framework.md))
  - [~] Microsoft Surface, con portalápiz, sensores y línea de despertar ([surface](docs/declaraciones/ctl-plataforma-surface.md), [surface-botones](docs/declaraciones/ctl-plataforma-surface-botones.md))
  - [~] Otras marcas: LG, Sony, Fujitsu, Gigabyte y Apple ([lg](docs/declaraciones/ctl-plataforma-lg.md), [sony](docs/declaraciones/ctl-plataforma-sony.md), [sony-spic](docs/declaraciones/ctl-plataforma-sony-spic.md), [fujitsu](docs/declaraciones/ctl-plataforma-fujitsu.md), [gigabyte](docs/declaraciones/ctl-plataforma-gigabyte.md), [apple](docs/declaraciones/ctl-plataforma-apple.md), [apple-gmux](docs/declaraciones/ctl-plataforma-apple-gmux.md))
  - [~] Sensores Nuvoton ([nuvoton](docs/declaraciones/ctl-plataforma-nuvoton.md))
  - [~] Sensores ITE ([ite](docs/declaraciones/ctl-plataforma-ite.md))
  - [~] Sensores Fintek ([fintek](docs/declaraciones/ctl-plataforma-fintek.md))
  - [~] Sensores de movimiento y de luz, también por el concentrador HID ([movimiento-luz](docs/declaraciones/ctl-plataforma-movimiento-luz.md))
  - [~] Lectores de huella de 15 marcas, para entrar en la consola, para el super sudo y en la pantalla de bloqueo ([huella](docs/declaraciones/huella.md), [lector-huella](docs/declaraciones/lector-huella.md))
  - [~] TPM 1.2 y 2.0; falta repartirlo entre clientes ([ctl-plataforma-tpm](docs/declaraciones/ctl-plataforma-tpm.md))
  - [~] Vigilantes de hardware ([vigilantes](docs/declaraciones/ctl-plataforma-vigilantes.md))
  - [~] IPMI por KCS, SMIC, BT y SSIF ([ipmi](docs/declaraciones/ctl-plataforma-ipmi.md))
  - [~] Iluminación RGB, con Logitech y Razer en su controlador de entrada ([rgb](docs/declaraciones/ctl-plataforma-rgb.md))
  - [~] NPU de Intel ([npu-intel](docs/declaraciones/ctl-plataforma-npu-intel.md))
  - [~] NPU de AMD; falta AIE4 ([npu-amd](docs/declaraciones/ctl-plataforma-npu-amd.md))
- [~] 41. Máquinas virtuales como anfitrión de Nuvarok
  - [~] virtio: transportes, red, memoria dinámica, azar, consola, vsock, discos, entrada y carpetas de virtio-fs ([virtio](docs/declaraciones/virtio.md), [virtio-net](docs/declaraciones/ctl-red-virtio-net.md), [virtio-balloon](docs/declaraciones/ctl-buses-virtio-balloon.md))
  - [~] Hyper-V: VMBus, red, pantalla, hora, apagado, memoria dinámica, discos, entrada y copia de archivos del anfitrión ([hv-vmbus](docs/declaraciones/ctl-buses-hv-vmbus.md), [hv-netvsc](docs/declaraciones/ctl-red-hv-netvsc.md))
  - [~] VMware: red vmxnet3, pantalla, hora, apagado, globo, pvscsi, puntero, portapapeles, carpetas, tamaño de ventana y arrastrar hacia Nuvarok ([vmware](docs/declaraciones/ctl-buses-vmware.md), [vmxnet3](docs/declaraciones/ctl-red-vmxnet3.md))
  - [~] VirtualBox: hora, globo, pantalla, puntero, portapapeles, carpetas y arrastrar hacia Nuvarok ([vbox](docs/declaraciones/ctl-buses-vbox.md), [vbox](docs/declaraciones/ctl-video-vbox.md))
  - [~] Xen: XenStore, red, apagado, discos, entrada y globo ([xen](docs/declaraciones/ctl-buses-xen.md), [xen-netfront](docs/declaraciones/ctl-red-xen-netfront.md))
  - [~] SPICE y el servicio que reúne la integración con el anfitrión; falta arrastrar hacia el anfitrión ([integracion](docs/declaraciones/integracion.md), [spice](docs/declaraciones/ctl-integracion-spice.md))

## Imagen

Se genera con `./construir.sh` en `imagen/nuvarok.img`, sin pruebas ni medición; con `./construir.sh pruebas`,
`./construir.sh medir` o las dos, con ellas encendidas (también se encienden en una imagen hecha: opciones `pruebas` y
`medir`, [registro](docs/declaraciones/registro.md)).
