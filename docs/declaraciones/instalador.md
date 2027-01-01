---
id: instalador
tipo: declaracion
capa: pieza
codigo: usuario/instalador
depende_de: [comun, biblioteca, entorno, archivos, disco, ext4, fat, usuarios, configuracion, distribuciones, teclado]
decisiones: [D-012, D-013, D-020, D-025, D-032, D-034, D-035, D-055, D-057, D-067]
errores: [E-463, E-491]
zonas_protegidas:
  - ruta: usuario/instalador/src/main.rs#particion
    huella: ""
    motivo: "Escribe la tabla de particiones del disco elegido."
  - ruta: usuario/instalador/src/arranque.rs#escribir
    huella: ""
    motivo: "Escribe en la partición de arranque, donde puede haber otro sistema, y cambia una versión por otra sin que falte nunca una completa."
  - ruta: usuario/instalador/src/arranque.rs#registrar
    huella: ""
    motivo: "Escribe las opciones de arranque del firmware."
---

# instalador

## Qué hace y qué promete
`instalador.elf` pregunta primero la personalidad (D-055) y después «nada» o
«lo básico» (D-025).
- **Personalidad:** `linux` o `ninguna`. Rige desde ese momento, también con
  «nada» (`sistema.personalidad`), y al instalar se anota en el disco.
- **Nada:** no instala nada; ofrece definir el super sudo y sale con 0.
- **Lo básico:** pregunta en qué disco, USB o interno, de los que da `ancla`;
  pide nombre, contraseña y super sudo; en ese disco agrega NUVAROK-SISTEMA en el espacio libre más grande
  (mínimo 512 MiB; si ya la hay, pregunta antes de reemplazarla), la formatea
  ext4, crea `/sistema`, `/personas` y la configuración, lleva todo al medio,
  la desmonta y llama a `sistema.instalado` con su GUID único. Si el disco no
  tiene una GPT que se lea, pregunta antes de escribirle una nueva (nunca al de
  arranque). El super sudo queda bajado al
  salir de cada intento y un fallo deja volver a intentar.
- **Gestor de paquetes** (D-034), con la personalidad de Linux: ofrece los del catálogo de `distribuciones`
  o «ninguno», lo anota en `linux.distribucion` y, ya instalado Nuvarok, lo
  descarga, estrena y prueba con las conexiones nuevas que pide a `sistema`. Si falla (sin red…)
  lo dice y cómo instalarlo después; la instalación queda terminada.
- No instala sobre una instalación en uso.
- **Arranque** (`arranque.rs`, `uefi.rs`): el disco elegido arranca solo. Copia,
  del disco desde el que corre, el cargador a `\EFI\NUVAROK\BOOTX64.EFI` y el
  núcleo, los programas y los paquetes de [controladores](catalogo.md) a `\NUVAROK`, en la partición de arranque (EFI) que el
  disco ya tenga, si hay sitio para dos versiones; si no, agrega
  NUVAROK-ARRANQUE (FAT32; dos versiones y una cuarta parte más, 512 MiB como mínimo).
  Los paquetes de controladores se copian y se releen por trozos, sin tenerlos en memoria. Lo de otros sistemas no se toca:
  `\EFI\BOOT\BOOTX64.EFI` solo se escribe si no existe o ya es el de Nuvarok. No
  copia `\NUVAROK\PRUEBAS`.
- **Elegir al encender:** si en esa partición hay un menú de arranque que lee
  `\loader\entries`, le agrega la entrada de Nuvarok y ese menú sigue siendo el
  primero del firmware. Si no lo hay, Nuvarok queda primero en `BootOrder` y los
  demás sistemas siguen en las opciones del firmware. Un disco USB con su propio
  `\EFI\BOOT\BOOTX64.EFI` no se anota en el firmware.
- **Actualizar** (orden `actualizar [imagen]` del intérprete): pide el super sudo
  y pone en el disco de la instalación la versión de esa `nuvarok.img` o, sin
  imagen, la que corre desde otro disco. No toca NUVAROK-SISTEMA ni
  `OPCIONES.TXT`. Si la partición de arranque no tiene sitio para la nueva junto a la que
  hay, agrega otra en espacio sin particionar o, si no lo hay, lo dice y no cambia nada; la
  vieja se queda donde estaba. La versión nueva se escribe y se relee en `\NUVAROK.NUE`; después
  la vieja pasa a `\NUVAROK.ANT`, la nueva a `\NUVAROK` y la vieja se borra. Si se
  corta entre los dos cambios, el [cargador](arranque.md) usa `\NUVAROK.ANT`.
  La ruta es la de Nuvarok también desde una terminal de Linux: la imagen que ahí está en `/home/<persona>/…` es
  `/disco/personas/<persona>/…` ([E-491](../errores/E-491.md)).

**Teclado.** Es lo primero que se pregunta, antes de cualquier contraseña: ocho
a la vista, cualquier otra por su nombre, o nada para dejar la puesta. Rige al
elegirla y se anota en el disco.

## Se toca libremente
Los textos.

## No tocar sin revisar
- `particion`: solo el disco elegido, y ninguna partición que no sea de tipo NUVAROK-SISTEMA se quita, salvo la de arranque que creó un intento fallido de la misma corrida.
- `escribir`: el orden de los cambios de nombre y sus barreras.

## Dónde tener más cuidado
El orden de los pasos: el super sudo va antes de tocar el disco.

## Pruebas
`inicio`, sección `terminal`: partición anterior, elección del disco y del espacio, claves,
plan, elección del gestor y opciones de arranque del firmware. No toca ningún disco ni el firmware. Poner
el arranque y `actualizar` se prueban usándolos: en la máquina real, Nuvarok arranca desde el SSD junto a Arch y
`actualizar` se usó muchas veces (dicho por César el 2026-12-29). El 2026-12-31 instaló en el SSD entero, con partición de arranque propia, y
arranca solo, sin ningún otro sistema ([I-143](../investigacion/propia/I-143.md)).
