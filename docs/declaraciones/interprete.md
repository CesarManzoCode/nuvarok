---
id: interprete
tipo: declaracion
capa: pieza
codigo: usuario/interprete
depende_de: [comun, biblioteca, entorno, archivos, usuarios, disco, ext4, ntfs, fat, linux, distribuciones, wifi, impresion, entrada, optica, cinta, scsi, controlador, modem, teclado, bluetooth, bluetooth-pila, buses, fido2, nfc, tarjetas]
decisiones: [D-025, D-026, D-028, D-032, D-033, D-035, D-044, D-058, D-060, D-062]
errores: [E-288, E-389, E-420]
zonas_protegidas: []
---

# interprete

## Qué hace y qué promete
`interprete.elf`, el intérprete de órdenes de la consola. Sin argumentos
atiende la terminal; con `-c <texto>` corre ese renglón y sale con 0 o 1.
- Con la personalidad de Linux y una distribución, la terminal es la shell de Linux de la persona ([D-060](../decisiones/D-060.md)); al salir de ella
  se cierra la sesión o la ventana. Si no se puede abrir, o acaba mal antes de 2 s, dice por qué y queda la de Nuvarok.
- `nuvarok` desde Linux abre este intérprete en la misma terminal y directorio, y `salir` vuelve; `nuvarok <orden…>` corre
  solo esa orden y devuelve 0 o 1 (2026-12-24, escrito, sin probar en la máquina real).
- En una ventana del escritorio `salir` (`exit`) cierra solo esa terminal, y en la consola, la sesión. `escritorio` entra al
  escritorio y, dentro de él, le pide salir con `ventanas::orden::SALIR` ([D-062](../decisiones/D-062.md); 2026-12-29,
  escrito, sin probar en la máquina real).
- `escritorio` con subórdenes lo controla desde fuera ([D-063](../decisiones/D-063.md); probado en la máquina real (dicho por César el 2026-12-29)):
  consultas (ventanas, espacios, monitores, atajos, capas, opciones), `accion`, `opcion` (hasta recargar), `sucesos` y
  `lote`; con `--json`, para guiones.
- A la terminal le dice su carpeta (`OSC 7`) y dónde empieza y acaba cada orden (`OSC 133`).
- Comillas, `\`, `;`, `&&`, `|` entre órdenes propias, `<` `>` `>>`,
  variables (`x=1`, `$x`, `$persona`, `$maquina`, `$dir`, `$inicio`,
  `$estado`), `~` y comodines `*` `?`. Una variable sin comillas no se parte
  en palabras. No hay `||`, `&` ni guiones.
- `impresora <orden…>`, `imprimir` y `escanear` hablan con [impresion](impresion.md), con una
  conexión nueva cada vez. `escanear` espera a que termine, guarda una página por archivo y con
  ctrl+C descarta el escaneo (escrito, sin probar).
- `ayuda` y `ayuda <orden>` salen de la tabla de `ayuda.rs`, que también
  alimenta el tabulador (órdenes y rutas).
- Lo que no es una orden se lanza como programa, con la terminal por medio: su
  salida se puede redirigir y ctrl+C lo termina. No recibe `|` ni `<`.
- Lo que Nuvarok no tiene se busca en Linux, si es la personalidad elegida (una ruta que exista, o un nombre
  que alguna distribución tenga) y se le presta la terminal, el ancla (con el
  super sudo levantado corre como root), el escritorio si hay y las asignaciones de
  delante. ctrl+C le llega como tecla; el código distinto de 0 se dice. `linux
  <distribucion> <orden…>` elige. El tabulador completa sus órdenes.
- `distribuciones` lista, instala y quita (pide «si»), con el avance; ctrl+C
  deja de esperar y el trabajo sigue.
- ctrl+C corta también las órdenes propias entre archivo y archivo o trozo y
  trozo, y un formateo en su siguiente escritura.
- Con el super sudo levantado, archivos y cuentas van por las conexiones del
  dueño (`ancla.archivos()`, `ancla.usuarios()`). `super-sudo <orden>` levanta,
  corre esa orden con sus redirecciones y baja.
- `sudo <orden de Linux…>` pide la contraseña de la persona y la corre como root de su distribución ([D-058](../decisiones/D-058.md)); no pasa por
  las órdenes propias. Si la orden es de Nuvarok y Linux no la tiene, dice que es de `super-sudo` antes de pedir nada.
- Antes de destruir (tabla nueva, quitar partición, formatear, baja de cuenta)
  dice qué se pierde y exige «si».
- `editar`: pantalla completa; no abre lo que no es texto.
- Las claves se borran de la memoria tras usarse.
- `formatear` ofrece ext4 y ntfs.
- `pantallas` lista gráficas y monitores con los nombres que usa `pantalla.*`; `pantallas <monitor>`,
  sus modos (2026-12-26, escrito, sin compilar ni probar).
- `actualizar [imagen]` lanza el [instalador](instalador.md) para poner otra versión de Nuvarok en el disco donde está instalado.

- Cada renglón va a la terminal en un solo mensaje; `ver` y `contar` leen de a 32 KiB; el tabulador solo pregunta
  adónde apuntan los enlaces cuyo nombre cuadra con lo escrito (2026-12-23, escrito, sin probar en la máquina real).

La orden `entrada` (`entrada_ordenes.rs`) hace lo de [entrada](entrada.md): sin nada, lista
aparatos y configuración; `emparejar`, `desemparejar`, `giro`, `embrague` y `poner clave=valor`
(2026-12-26, escrito, sin compilar ni probar).

La orden `wifi` (`wifi_ordenes.rs`) hace todo lo de [wifi](wifi.md): ver, buscar, conectar
(también redes ocultas y 802.1X, con certificados por ruta), guardadas y sus ajustes,
detalles, punto de acceso, país, ahorro y despertar. La contraseña no se ve al teclearla salvo con
`--mostrar`. Sin tarjeta, lo dice. No hay completado de sus subórdenes.

La orden `modem` (`modem_ordenes.rs`) pasa cada línea a la familia [modem](modem.md), pide el
PIN y el PUK sin que se vean y descarga perfiles eSIM por la red del sistema. Lo que cambia
el PIN o la eSIM pide `super-sudo`: la conexión entera de los módems y la de `red` se piden a
`sistema` en ese momento ([E-420](../errores/E-420.md)).
`camara` y `tv` usan la conexión a nombre del intérprete; si falta decidir, preguntan a
quien está delante y, con la clave del super sudo, lo dejan guardado. `camara permisos`,
`pedidos`, `permitir`, `negar`, `preguntar` y `olvidar` piden `super-sudo`.

Las unidades ópticas y de cinta (`unidades_ordenes.rs`, 2026-12-27, escrito, sin compilar
ni probar): `unidades`, `expulsar`, `optica` (ver, copiar a imagen, extraer audio a WAV),
`grabar` (imagen de datos, WAV, plano `.cue`, borrar, formatear; de una vez con `--entera`,
simular, dejar abierto, verificar), `cinta` (posición, marcas, borrar, ver y crear particiones, leer y escribir un archivo, compresión, cifrado, alertas)
y `cambiador`. Sin `--unidad` usan la única que haya. Lo que destruye exige «si», también
grabar; una copia no pisa un archivo que ya existe. Menos `unidades`, `expulsar`, `optica
copiar`, `bloquear` y `soltar`, piden `super-sudo`.

`raid` (`raid_ordenes.rs`, 2026-12-27, escrito, sin compilar ni probar): ver los volúmenes del
firmware, armarlos (`--leer`, `--incompleto`, `--forzar`), soltarlos, dar un disco de reemplazo,
sacar un miembro y comprobar. Menos ver, pide `super-sudo`; dar un disco, sacar un miembro y
forzar exigen «si».

Los periféricos (`perifericos_ordenes.rs`, 2026-12-27, escrito, sin compilar ni probar):
`periferico` (lista, `negar`, `permitir`, `cancelar`, `diario`; ver [buses](buses.md);
`negar`, `permitir` y `diario` piden `super-sudo`, y sin él la lista no muestra los
diarios),
`serie` (una terminal en un puerto serie con velocidad, formato y flujo; se sale con ctrl+a
y x; con `|` manda la entrada y muestra lo que contesta), `tarjeta` (lectura, APDU, PIV y
OpenPGP, ver [tarjetas](tarjetas.md)), `nfc` (leer, escribir y emular NDEF, ver
[nfc](nfc.md)) y `fido` (datos, PIN, credenciales, borrar, huellas, guiño y restablecer,
ver [fido2](fido2.md)). Cada una abre la función en `buses`, la usa y la suelta.

**`huella`** (`huella_ordenes.rs`, 2026-12-27, escrito, sin compilar ni probar): `listar`,
`registrar <nombre>`, `borrar <número>` (con una cuenta al final, las de otra, con
`super-sudo` delante), `entrar si|no` y `super-sudo si|no`. `super-sudo orden…` y
`super-sudo levantar` leen el dedo si la persona lo permitió; Enter pasa a la clave.

**`teclado`.** Dice la distribución puesta, las lista (`lista [texto]`) y pone
una (`poner <nombre>`).
La orden `bluetooth` (`orden_bluetooth.rs`) usa el servicio con una conexión que
pide a `sistema`; encender, visible y nombre los guarda en la configuración; los
archivos van con una conexión propia con `archivos`, con la credencial de quien
los pide. Las difusiones de audio (`difusiones`, `difusion difundir|escuchar|parar`)
van al perfil `le-audio` con una dirección nula.

`bloquear` pide a [sistema](sistema.md) que bloquee la sesión.

## Se toca libremente
Órdenes, textos de ayuda y colores.

## No tocar sin revisar
Nada.

## Dónde tener más cuidado
Las órdenes que borran y las de discos; el reenvío de la terminal a un
programa (`atender_programa`).

## Pruebas
`inicio`, sección `terminal`: análisis, comodines y rutas, tabulador, modos de
permisos y el texto del editor (la biblioteca del crate). Las órdenes que
hablan con servicios se prueban usándolas.
