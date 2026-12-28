---
id: ancla
tipo: declaracion
capa: pieza
codigo: usuario/ancla
depende_de: [comun, biblioteca, entorno, archivos, usuarios, usb, disco, cripto]
decisiones: [D-008, D-011, D-028, D-029, D-032, D-035, D-058]
errores: [E-262, E-268, E-275, E-288, E-420]
zonas_protegidas:
  - ruta: usuario/ancla/src/servicio.rs#exigir
    huella: ""
    motivo: "La comprobación de cada orden protegida. Lo abierto es lo que la configuración no pone más lo que la sesión levantó y no venció; saltarse la llamada o mirar la sesión de otra conexión entrega la máquina sin super sudo."
  - ruta: usuario/ancla/src/servicio.rs#retirar_dado
    huella: ""
    motivo: "Retira lo entregado (conexiones del dueño con archivos y usuarios, protecciones de la base) al bajar, vencer, cambiar la configuración u olvidar la sesión. Un camino que no pase por aquí deja a un programa con el poder del dueño."
  - ruta: usuario/ancla/src/servicio.rs#comprobar_llave
    huella: ""
    motivo: "La única puerta del super sudo: la espera por claves malas se mira antes de derivar y la clave se compara con usuarios::contrasenas, en tiempo constante."
  - ruta: usuario/ancla/src/llave.rs#guardar
    huella: ""
    motivo: "Cómo queda la llave del dueño (derivada, 0600 en un directorio 0700, escritura atómica). Cambiar el formato o el lugar deja la máquina sin super sudo o permite definir otro encima."
  - ruta: usuario/ancla/src/sesiones.rs#identificar
    huella: ""
    motivo: "Une una conexión a la sesión de una persona. La identidad y lo levantado son de la sesión; mezclarlas presta lo levantado por uno a otro."
  - ruta: usuario/ancla/src/discos.rs#preparar_escritura
    huella: ""
    motivo: "Todo pedido de escritura pasa por aquí: el disco tiene que ser el mismo que se nombró, el tramo caber y lo que arranca una máquina quedar señalado. Aflojarla escribe en otro disco o deja una máquina sin arrancar."
  - ruta: usuario/ancla/src/discos.rs#libre_de_montajes
    huella: ""
    motivo: "Impide escribir en crudo sobre un volumen montado, que lo corrompe."
  - ruta: usuario/ancla/src/servicio/huella.rs#huella_marcar
    huella: ""
    motivo: "Marca huellas para el super sudo solo tras comprobar la llave."
  - ruta: usuario/ancla/src/servicio/huella.rs#huella_estado
    huella: ""
    motivo: "Levanta protecciones cuando el dedo coincide, solo para la conexión y sesión que lo pidieron."
---

# ancla

## Qué hace y qué promete

El servicio `ancla` (D-008, D-032). Es el único que tiene el recurso raíz, la
conexión del dueño con `archivos`, una sesión del dueño con `usuarios` y la
escritura en los discos; nadie los pide a otro. Contrato y cliente en
`usuario/entorno/src/ancla.rs`.

- **Identidad**: la primera conexión es de `sistema`. Una conexión nueva sale
  con la sesión de la que la abrió. `IDENTIFICAR` la pasa a la sesión de una
  persona con un testigo de `usuarios`; una sesión por entrada. Lo levantado es
  de la sesión: bajar o vencer lo quita a todas sus conexiones. Al cerrarse su
  última conexión se olvida y se retira lo entregado.
- **Super sudo**: es la llave del dueño, no de una persona; quien la sabe
  levanta. La definen `sistema` o el dueño cuando no la hay. Claves malas:
  `cuentas.intentos` y `cuentas.espera_segundos`, la espera se duplica (tope
  15 min) y es por sesión. Queda en `/sistema/ancla/super-sudo`.
  `ESTADO`, que el escritorio pide cada 2 s, solo vuelve a leer ese archivo si
  cambió su nodo, tamaño, modificación o cambio (2026-12-23); comprobar una
  clave lo lee siempre.
- **Sudo** (`SUDO`, [D-058](../decisiones/D-058.md)): con la contraseña de su cuenta, que comprueba
  `usuarios` con su propia espera, quien está en el grupo `configuracion` (el que
  `sistema` le da a la persona al instalar) puede ser root dentro de una
  distribución (`DISTRIBUCION`), con una conexión limitada a `/linux/<id>`; en lo
  demás sigue siendo la persona. En la sesión del dueño la clave es el super sudo.
  No levanta protecciones y es de esa conexión, no de la sesión: al cerrarse, lo
  entregado se revoca.
- **Protecciones** (`discos`, `sistema`, `arranque`, `aparatos`, `cuentas`,
  `base`, `gestores`): puestas según las claves `ancla.*`; antes de tener configuración, o
  si se pierde, todas. Cada negativa dice qué guarda, qué se puede romper y que
  se levanta con `super-sudo <nombre>`. Lo levantado y lo negado quedan en un
  registro en memoria (`REGISTRO`): `sistema` y el dueño lo ven entero; los
  demás, lo suyo.
- **Discos**: los USB (`usb`) y los internos (`disco`), todos con el mismo
  trato: escribirlos o montarlos pide `discos`. El ancla le pone a cada uno un
  id que no repite; el que se desconecta lo pierde y quien lo tenía recibe
  `NoEncontrado`, aunque vuelva a conectarse. Escribir en una partición EFI de
  cualquier disco pide además `arranque`; también todo un disco cuya tabla es
  MBR o una GPT dañada, y el de arranque si no tiene GPT. No se escribe sobre lo montado
  ni se monta un tramo con escritura sin vaciar. Montar y desmontar lo del
  sistema (`/`, `/sistema`, `/personas`, `/linux`, `/disco` y lo que montó `sistema`)
  pide además `sistema`.
- `sistema` (la primera conexión) monta y desmonta sin super sudo.

**Con el dedo.** Una persona puede permitir, escribiendo la llave, que sus huellas de ese
momento levanten como ella (`HUELLA_SUPER_SUDO`); quitarlo no pide llave, y definir o cambiar
la llave las desmarca todas. `HUELLA_LEVANTAR` pide a [usuarios](usuarios.md) comprobar el
dedo y `HUELLA_ESTADO` levanta al coincidir, sin detener el servicio; un dedo que no coincide
cuenta como clave mala de la sesión. La clave sigue sirviendo siempre (2026-12-27, escrito,
sin compilar ni probar).

Límites que hay que saber:

- Un recurso ya entregado (`RECURSO`, incluido `Ancla`) no se puede retirar:
  bajar no lo quita.
- Un recurso de aparatos deja llegar a un disco sin pasar por `ancla`: lo que
  protege los discos vale para lo que va por aquí.
- Lo que un programa haya hecho con la conexión de `usuarios` del dueño (abrir
  otra sesión) puede sobrevivir a `BAJAR`.
- Escribir la tabla de particiones de un disco con GPT solo pide `discos`.
- Las claves llegan por el canal y quedan en cero después; las copias que hace
  el núcleo al pasar el mensaje no dependen de esta pieza.

El hilo que sigue la configuración espera lugar en vez de dejar de seguirla con el canal lleno. ([E-288](../errores/E-288.md); 2026-12-23, escrito, sin probar en la máquina real).

- **Vigía** (`VIGIA`, 2026-12-27, escrito, sin compilar ni probar): quien entrega algo que
  solo vale con una protección abierta (`sistema`, ver [E-420](../errores/E-420.md)) recibe un
  canal que el ancla cierra por `retirar_dado` en cuanto deja de estarlo. Falla si no lo
  está. Con `ancla` muerta el canal también se cierra.
- **Ópticas, cintas y cambiadores** (`opticas.rs`, 2026-12-27): un hilo con sus propias
  conexiones monta de solo lectura en `/discos/<nombre del volumen>` el disco óptico que se
  pone, y lo desmonta y quita el directorio cuando sale. Uno que la persona desmontó no
  vuelve a montarse hasta que lo cambien; uno de audio o en blanco no se monta y se dice.
  `UNIDADES` las lista con su clase. `UNIDAD` entrega una conexión con `disco` que solo
  alcanza esa unidad: para mirar y mover el disco de una óptica no pide nada; entera
  (grabar, cintas) pide `discos` y se retira al bajar o vencer, como los de `VIGIA`
  ([E-420](../errores/E-420.md)); `disco` solo la deja terminar lo que tenga a medias, porque
  cortar una grabación arruina el disco (2026-12-28). Un disco común nunca se da así. Escrito,
  sin compilar ni probar.
- **RAID del firmware** (`discos/raid.rs`, 2026-12-27, escrito, sin compilar ni probar): `RAID`
  dice qué hay, sin escribir. `RAID_ARMAR`, `RAID_SOLTAR`, `RAID_AGREGAR`, `RAID_SACAR` y
  `RAID_COMPROBAR` piden `discos`; dar un disco que arranca una máquina, también `arranque`.
  Lo arma [capas](capas.md). Un volumen armado es un disco más, y los que lo forman no se
  escriben ni montan aparte (`libre_de_montajes`). No se toma un disco con algo montado o a
  medio escribir, ni se suelta un volumen montado. Solo discos internos.
  Si `capas` cae, `sistema` le da al ancla la que la reemplaza (`orden::CAPAS`, solo por la
  primera conexión): se suelta lo montado de lo armado y se dice qué se perdió. Un volumen
  no se vuelve a armar solo: lo pide la persona (2026-12-27).
  `Disco::armado` lo distingue: el instalador no lo ofrece, porque no se podría arrancar.

## Se toca libremente

Los textos de las negativas y del registro, el tamaño del registro y la
descripción de cada protección.

## No tocar sin revisar

- `servicio.rs#sudo`, `servicio.rs#distribucion`: quién es root de una distribución, y solo de ella.
- `servicio.rs#exigir`, `servicio.rs#retirar_dado`, `servicio.rs#comprobar_llave`:
  deciden quién puede y lo deshacen.
- `llave.rs#guardar`: la llave guardada.
- `sesiones.rs#identificar`: de quién es cada conexión.
- `discos.rs#preparar_escritura`, `discos.rs#libre_de_montajes`: lo que protege
  los discos.

`huella.rs#huella_marcar` y `#huella_estado`: quién puede marcar huellas y cuándo una
lectura levanta protecciones; levantar para una conexión o sesión que no la pidió entrega el
poder del dueño.

## Dónde tener más cuidado

- El hilo que atiende no puede esperar a `configuracion`, que le pregunta al
  ancla: por eso las claves las lee un hilo aparte.
- `archivos`, al montar un tramo de un disco, tiene que respetar
  `solo_lectura` en su aparato de bloques.
- Una orden nueva que dé algo: decida qué protección pide y anótela en
  `retirar_dado` si se puede retirar.

## Pruebas

Sección `ancla` de `inicio` (`pruebas/ancla.rs`): `archivos`, `usuarios` y
`ancla` propios, con `usb` (dos discos en memoria), `disco` (uno interno) y
`configuracion` simulados. Identidades; definir la llave; seguir las claves `ancla.*`; el texto
de cada negativa; espera por claves malas; levantar, heredar, bajar y vencer,
con las conexiones revocadas; recursos y base; escribir en los tres
discos con super sudo y no sin él; sus particiones EFI; un disco que se
desconecta y vuelve; montar y escribir sin pisarse; olvidar la sesión, cambiar la llave y el
registro.
