---
id: usuarios
tipo: declaracion
capa: pieza
codigo: usuario/usuarios
depende_de: [comun, biblioteca, archivos, cripto, buses, controlador]
decisiones: [D-011, D-017, D-021, D-029, D-030, D-031, D-035, D-045]
errores: [E-080, E-081, E-082, E-075, E-119, E-274, E-446]
zonas_protegidas:
  - ruta: usuario/usuarios/src/contrasenas.rs#verificar
    huella: ""
    motivo: "Texto guardado de la contraseña, comparación en tiempo constante, derivación «de mentira» para cuentas que no existen y renovación de parámetros. Comparar con `==` o salir en el primer byte distinto revela la etiqueta por el tiempo; cambiar el texto guardado deja sin entrar a todos los usuarios."
  - ruta: usuario/usuarios/src/servicio.rs#autenticar
    huella: ""
    motivo: "Decide quién entra: contraseña, bloqueo con espera, cuenta bloqueada o vencida y el mismo error para usuario inexistente y contraseña mala. Es la puerta de toda identidad del sistema; una comprobación omitida entrega una cuenta."
  - ruta: usuario/usuarios/src/servicio.rs#exigir_dueno
    huella: ""
    motivo: "Las guardas contra la escalada de derechos: solo el dueño de la máquina (o quien tiene `maquina.dueno`) da ese derecho, toca los datos o la contraseña del dueño o mete gente en un grupo que lo da. Aflojarlas deja que quien administra usuarios se haga dueño de la máquina."
  - ruta: usuario/usuarios/src/servicio.rs#anotar_fallo
    huella: ""
    motivo: "Los intentos fallidos y la espera, por cuenta y por origen. El castigo va al origen que falla y nunca a la cuenta entera: pasar la cuenta o el origen por alto convierte el límite en una forma de dejar fuera al dueño legítimo (E-080)."
  - ruta: usuario/usuarios/src/servicio.rs#revocar_archivos
    huella: ""
    motivo: "Retira la conexión con `archivos` que se dio a una sesión, con la misma conexión que la creó. Si una sesión se cierra por un camino que no pasa por aquí, el programa conserva el canal y sigue con la credencial de esa persona (E-081)."
  - ruta: usuario/usuarios/src/servicio.rs#abrir_sesion
    huella: ""
    motivo: "Entrega la conexión con `archivos` de una sesión. Quién da cuál credencial (la del dueño sale de la conexión del dueño; las demás, de una conexión delegada) es lo que impide que un programa corra con una identidad que no es la suya."
  - ruta: usuario/usuarios/src/servicio.rs#op_verificar
    huella: ""
    motivo: "Reconoce un testigo o una conexión presentada por otro servicio por el identificador del objeto del núcleo (`id_relacionado`), no por lo que el cliente diga. Es lo que permite a otro servicio saber quién es un programa sin recibir su sesión."
  - ruta: usuario/usuarios/src/servicio/huella.rs#coincide
    huella: ""
    motivo: "Comprueba que la huella que el lector dio por buena es de la cuenta y sigue siendo la guardada. Sin eso entra cualquier dedo registrado en el lector."
  - ruta: usuario/usuarios/src/servicio/huella.rs#estado_huella
    huella: ""
    motivo: "Entrega la sesión tras coincidir, con las mismas guardas que la contraseña (bloqueo y vencimientos)."
  - ruta: usuario/usuarios/src/formato.rs#base
    huella: ""
    motivo: "El formato de los archivos de la base (escapes, campos, marcas, contadores y política). El servicio se niega a arrancar con una base que no entiende; cambiar un campo sin leer lo viejo deja a todos los usuarios guardados fuera."
  - ruta: usuario/usuarios/src/protocolo.rs#formas
    huella: ""
    motivo: "La forma en bytes de peticiones y respuestas, números de operación y de error: la comparten el servicio, su cliente y cualquier servicio que le hable. Cambiar un campo o un número rompe a todos sin que el compilador lo note."
  - ruta: usuario/usuarios/src/servicio/huella.rs#cuenta_de
    huella: ""
    motivo: "De quién son las huellas que una sesión toca. Aflojarla deja a cualquiera registrar su dedo en la cuenta de otro."
  - ruta: usuario/usuarios/src/servicio/huella.rs#super_sudo_con_huella
    huella: ""
    motivo: "Qué huellas levantan el super sudo. Si las marca quien no sabe la llave, la contraseña de una cuenta basta para tenerlo."
---

# usuarios

El servicio de **usuarios** de Nuvarok (`usuario/usuarios`, crate `usuarios`,
programa `usuarios.elf` del paquete de arranque), escrito el 2026-12-20: la
base de usuarios y grupos, las contraseñas, las sesiones y los derechos del
sistema con nombre. Es una pieza de modo usuario encima de la base
([D-030](../decisiones/D-030.md), [D-029](../decisiones/D-029.md)) y de
[archivos](archivos.md): no pidió ninguna llamada ni recurso nuevo al
núcleo. Lo aprendido está en [I-037](../investigacion/externa/I-037.md): se
toman principios generales, sin copiar código de nadie
([D-011](../decisiones/D-011.md), [D-045](../decisiones/D-045.md)); nada
propio de Linux entra a la base ni a las piezas generales
([D-021](../decisiones/D-021.md), [D-031](../decisiones/D-031.md)).

## Qué hace y qué promete

**Biblioteca y programa.** El crate es biblioteca (`Cliente` para hablar con
el servicio, `Servicio` y `servir`/`servir_con` para correrlo) y programa
(`main.rs`). El programa recibe en su mensaje inicial **dos** canales
`papel::CANAL`: `usuarios` (el extremo de servicio de la primera conexión de
clientes) y `archivos` (una conexión con `archivos` con **todos los
permisos**, la del dueño de la máquina). Si falta uno, dice el error completo
([D-035](../decisiones/D-035.md)) y termina.

**La base.** Usuarios (número, nombre, grupo principal, directorio de inicio,
programa de entrada, nombre completo, marca de bloqueo, vencimientos de la
cuenta y de la contraseña y vigencia), grupos (número, nombre, miembros,
derechos) y la **política** de intentos y contraseñas. Se guarda con el
propio servicio de archivos, nunca por un disco directo:

- directorio `/sistema/usuarios` (dueño: la cuenta del servicio, 1:1; permisos
  `0o700`) con tres archivos de texto (`0o600`): `usuarios`, `grupos` y
  `politica`. Los dos primeros tienen un registro por línea, de campos
  separados por `:` al estilo de `passwd` y `group`, con un encabezado
  (`#nuvarok-usuarios 1 siguiente=N`) que lleva el contador de números; los
  `\`, `:` y saltos de línea de los textos se escapan (`formato::campos` es
  el único lector de dónde acaba un campo y es público: quien lea el texto
  guardado lo usa, [E-119](../errores/E-119.md)). El campo de contraseña
  es `x` (ninguna), `sin` (**sin contraseña por marca explícita**) o el texto
  derivado. `politica` son líneas `clave=valor` (si falta el archivo se toma la
  política de fábrica; una clave repetida, desconocida o con un valor que no
  sirve es un error).
- cada cambio reescribe la base completa en archivos `.nuevo`, los vacía y los
  renombra sobre los viejos (primero `politica`, luego `grupos` y por último
  `usuarios`); si guardar falla, el cambio en memoria se deshace y el error
  vuelve completo a quien lo pidió. La renovación de una derivación al entrar
  (que no cambia nada de lo que el usuario ve) es la excepción: vale aunque no
  se guarde, y el error se muestra por pantalla. **Los intentos fallidos no se
  guardan** (ver «Política y esperas»).
- el servicio **se niega a arrancar** con una base que no entiende y dice por
  qué; nunca la reescribe a ciegas.
- números únicos: los automáticos salen de un contador persistido que solo
  crece (desde 1000) y **nunca se reutilizan**, así los archivos de un
  usuario dado de baja no pasan a otro; los explícitos se aceptan si están
  libres. Los miembros de un grupo viven solo en el grupo.
- cuentas fijas: el **dueño de la máquina** (nombre `dueno`, número 0,
  grupo `dueno`, marca de dueño; hay exactamente uno, no se da de baja ni se
  bloquea y tiene implícitos todos los derechos) y la **cuenta del servicio**
  `usuarios` (1:1, bloqueada y sin contraseña, es el dueño de la base).
- **sin base**: si `/sistema/usuarios` no existe, el servicio crea la del
  dueño de la máquina, **en lo temporal de `archivos`** (su raíz en memoria,
  que se pierde al apagar), y lo dice por pantalla. El dueño nace marcado
  sin contraseña (decisión explícita, la única forma de cuenta sin
  contraseña) y debe ponerse una al entrar. `usuarios`
  nunca habla con `disco`: todo va por `archivos`.

**Contraseñas** (`contrasenas.rs`, con `argon2` y `blake2b` de
[cripto](cripto.md), que `usuarios` sigue reexportando desde el 2026-12-21). Derivación
lenta con sal: **Argon2id** (RFC 9106, versión 0x13) sobre **BLAKE2b**
(RFC 7693), escritos en el proyecto como se escribió HMAC-SHA-256 en
[depuracion-red](depuracion-red.md). Se eligió porque gasta tiempo y
**memoria** a la vez (lo que encarece los equipos especializados de quien robe
la base), es la que recomienda el RFC actual y sus vectores de prueba sirven
para comprobar lo escrito. Parámetros por omisión: 19456 KiB, 2 pasadas, 1
carril (el mínimo que recomiendan las guías públicas), sal de 16 bytes del
azar del núcleo y etiqueta de 32. El texto guardado es
`argon2id$v=19$m=…,t=…,p=…$<sal>$<etiqueta>` (hexadecimal): los parámetros
viajan con cada contraseña, así se pueden subir sin invalidar nada; al
entrar con parámetros distintos de la política, se vuelve a derivar y guardar.
La etiqueta se compara en **tiempo constante**; si el usuario no existe o no
tiene contraseña se hace igual una derivación de mentira, para que el tiempo
no diga qué cuentas existen. Con más de un carril, **cada carril corre en su
propio hilo**, como pide el algoritmo (los carriles de una porción no dependen
entre sí; se espera a todos antes de la porción siguiente); con uno no se crea
ningún hilo, y si no se puede crear un hilo, ese carril lo llena quien llama
con el mismo resultado. Los vectores de prueba se copiaron del texto de RFC
9106 (5.3, con su resumen previo y los bloques de cada pasada) y de RFC 7693
(apéndice A): la sección de pruebas los comprueba.

**Política y esperas** (`Politica`; la cambia quien administra y **se guarda
con la base**: sobrevive a reiniciar el servicio, [E-082](../errores/E-082.md)):
intentos antes de la espera (5), espera inicial (10 s, se duplica con cada
fallo de más, tope 15 min), largo mínimo de la contraseña (8) y parámetros de
derivación.

Los intentos fallidos se cuentan **en memoria, por cuenta y por origen** de la
conexión, no por cuenta ([E-080](../errores/E-080.md)). El origen es la raíz de
la conexión (la primera conexión es su propia raíz; las que abre
`ABRIR_CONEXION` heredan la de la que salieron) más el texto de origen (hasta
64 bytes, sin caracteres de control) que dice en cada intento quien abrió la
conexión: una terminal, una dirección de red (`Cliente::con_origen`). Pasados
los intentos, **ese origen** espera (`Esperar(ms)`): la espera inicial y el
doble con cada fallo de más hasta el tope; durante la espera no se acepta otro
intento de ese origen, y los que lleguen no cuentan ni la alargan, así quien
insiste no se castiga más. Quien entra con la contraseña correcta desde otro
origen **no espera nada**: nadie puede dejar fuera a una cuenta, solo frenar
sus propios intentos. Un nombre que no existe se anota igual que uno que
existe (la espera no dice qué cuentas hay). Un intento acertado borra los
fallos de su origen y de ninguno más; quien administra puede reiniciarlos
todos (`reiniciar_fallos`, o fijar la contraseña). Los fallos se olvidan tras
una hora sin fallar y se anotan a lo más 4096 pares (cuenta, origen): pasado
eso se olvida el más viejo.

*Por qué por origen y con tope, y no un bloqueo de la cuenta.* Un bloqueo total
castiga a la cuenta, y la cuenta la usan su dueño y quien intenta adivinarla:
con él, quien conoce el nombre la deja fuera cuando quiere. Una espera por
origen frena a quien falla (cada fallo de más cuesta el doble, y Argon2id ya
cuesta tiempo y memoria por intento) y no toca a nadie más; el tope evita que
un origen quede fuera para siempre por una racha de errores, y no hay
bloqueo que alguien tenga que levantar a mano. Se pueden marcar vencimientos
(de la cuenta y de la contraseña, con vigencia en días): una contraseña
vencida no entra pero se cambia sin sesión con la vieja (`ContrasenaVencida`).

**Sesiones.** Una conexión con `usuarios` nace **anónima**: solo puede abrir
otras conexiones y entrar. `ENTRAR` (nombre y contraseña) liga la sesión a la
conexión y devuelve su información más **un canal con `archivos` con la
credencial de esa persona** (`Cliente::crear_conexion(&credencial, DELEGAR)`
del cliente de `archivos`; para el dueño, la credencial con todos los
permisos). **La identidad de un programa es la conexión que tiene, nunca lo
que dice**: lo que el servicio sabe de quién habla es la conexión por la que
le hablan, y otro servicio reconoce a un programa por el *testigo* que este
le presenta. Las credenciales se fijan al entrar (los grupos adicionales son
los de ese momento); los derechos con nombre se consultan en vivo.

- `CAMBIAR_DE_USUARIO` crea otra conexión y otra sesión (la de quien lo pide
  sigue igual), con la contraseña del otro o con permiso explícito
  (`usuarios.suplantar`); para el **dueño de la máquina** se exige su
  contraseña o `maquina.dueno`, nunca solo suplantar.
- `TESTIGO` entrega una conexión restringida a **consultas**: quién es y qué
  derechos tiene (`YO`, `TIENE_DERECHO`, `DERECHOS`); no administra, no
  cambia contraseñas ni pide otro testigo. `VERIFICAR` (otro servicio
  presenta un canal, y opcionalmente un derecho) responde quién es esa
  conexión, reconociéndola por el identificador del objeto del núcleo.
- `SALIR`, cerrar la conexión, dar de baja o bloquear al usuario cierran su
  sesión y sus testigos **y revocan la conexión con `archivos` que se dio a
  la sesión** ([E-081](../errores/E-081.md)): el servicio la revoca con la
  misma conexión de `archivos` que se la creó (`REVOCAR`, ver
  [archivos](archivos.md)), así que el programa que conserve el canal solo
  recibe `Revocada`, y lo que tenía abierto o mapeado se cierra, igual que las
  conexiones que haya creado desde ella. Con la misma conexión se puede volver a
  entrar.
- cambiar la contraseña (`cambiar_contrasena_con`, `cambiar_contrasena_de_con`,
  `fijar_contrasena_con`) con la opción `CERRAR_OTRAS_SESIONES` cierra además
  las demás sesiones de esa cuenta y revoca sus conexiones con `archivos`
  (la de la conexión que lo pide, si es de esa cuenta, sigue): para quien
  cambia la contraseña porque sospecha que alguien la tiene.
- las conexiones sin sesión (anónimas) devuelven `SinSesion`; los errores de
  nombre y contraseña son **el mismo** para no decir cuál falló.

**Huella** (`huella.rs` y `servicio/huella.rs`), otra forma de entrar que vale solo en la
cuenta cuyo usuario la activa. `sistema` le da al lanzarlo un tercer canal, `plataforma`, que
es la única conexión que maneja huellas ([plataforma](plataforma.md)); sin él las operaciones
de huella contestan que no hay lector. Operaciones: inscribir (40, pide la contraseña), estado
(41), listar (42), borrar (43), activar (44, pide la contraseña), entrar (45, sin sesión),
cancelar (46), marcar o desmarcar para el super sudo (47) y comprobar el dedo sin abrir sesión
(48); el error es el 21 (`Huella`). Cada sesión maneja solo las huellas de su cuenta; las de
otra, solo el dueño de la máquina (o el super sudo, que entra como él). Poner la marca de
super sudo y comprobar es solo del dueño (lo hace [ancla](ancla.md) tras ver la llave); la
propia se puede quitar. Las huellas nuevas nacen sin la marca. El dueño no escribe contraseña
para registrar ni activar. Hay una lectura a la vez, con
plazo (30 s para entrar, 120 s para inscribir), y quien la pide pregunta cómo va; al coincidir,
`estado` entrega la sesión y el canal con `archivos`. Un dedo que no coincide cuenta como un
intento fallido del origen, y la cuenta bloqueada o vencida no entra. Hasta 10 huellas por
cuenta. Se guardan en `/sistema/usuarios/huellas` cifradas con AES-GCM, con la llave en
`huella.clave` (ambos `0o600`); al dar de baja la cuenta se quitan.

**Derechos con nombre.** Cadenas `servicio.accion` que tiene un usuario o un
grupo. Los de este servicio: `usuarios.administrar`, `usuarios.suplantar`,
`maquina.dueno`; por convención, `maquina.apagar` y `volumenes.montar` para
otros servicios, que definen los suyos sin tocar este. Otros servicios los
consultan por una sesión (`tiene_derecho`, `derechos`, `verificar`). Guardas
contra la escalada: solo el dueño o quien tiene `maquina.dueno` da ese
derecho, cambia los datos o la contraseña del dueño, o agrega miembros o
grupo principal a un grupo que lo lleva. Quitar un derecho vale al instante.

**Super sudo y ancla.** Son del servicio [ancla](ancla.md): aquí toda decisión
pasa por una sesión, una contraseña o un derecho con nombre, y `ancla` reconoce
a cada persona con un testigo de su sesión y guarda la llave del dueño con
`usuarios::contrasenas`.

Errores (`ErrorUsuarios`, con texto): `Credenciales`, `Esperar(ms)`,
`CuentaBloqueada`, `CuentaVencida`, `ContrasenaVencida`, `SinSesion`,
`YaHaySesion`, `SinDerecho`, `NoExiste`, `YaExiste`, `NombreInvalido`,
`NumeroEnUso`, `NumerosAgotados`, `EnUso`, `EsDueno`, `ContrasenaCorta(min)`,
`Invalido`, `Almacen`, `Derivacion`, `Archivos`, `Huella`.

## Lo que falta
- El directorio de inicio se crea vacío: los archivos iniciales de una distribución los pone la personalidad de Linux ([linux](linux.md), [E-446](../errores/E-446.md)).
- La llave de las huellas está junto al archivo: solo protege si el volumen va cifrado.
- La huella no se compiló ni se probó, ni con un lector.
- La entrada con huella y el desbloqueo con ella están en [sistema](sistema.md), que guarda
  el bloqueo aunque lo pinte el escritorio.

## Se toca libremente
- Los textos de los avisos, de los errores y de la pantalla.
- La política por omisión (intentos, esperas, parámetros) mientras siga por
  encima del mínimo que recomienda [I-037](../investigacion/externa/I-037.md).
- Agregar derechos con nombre y operaciones **nuevas** al final de la lista
  (números nuevos), sin cambiar los que hay.
- El orden y el formato de las listas que devuelve el servicio.
- El cliente (`cliente.rs`) mientras hable la misma forma en bytes.

## No tocar sin revisar
Cada zona protegida de arriba:
- **`contrasenas.rs#verificar`**: comparación en tiempo constante, derivación
  de mentira y texto guardado.
- **`servicio.rs#autenticar`, `#anotar_fallo`, `#exigir_dueno`,
  `#abrir_sesion`, `#revocar_archivos` y `#op_verificar`**: quién entra, a
  quién se frena y por qué origen, quién puede cambiar a quién, quién recibe
  qué credencial, cuándo se le retira y cómo se reconoce a un programa. Una
  regla omitida entrega identidades o deja fuera a quien no debe.
- **`servicio/huella.rs#cuenta_de` y `#super_sudo_con_huella`**: de quién son las huellas
  que se tocan y cuáles abren el super sudo.
- **`formato.rs#base`** y **`protocolo.rs#formas`**: lo guardado y lo que se
  dicen el servicio y sus clientes.

## Dónde tener más cuidado
- **La revocación depende de que `archivos` conteste.** Si `revocar` falla
  (el servicio de archivos no contesta, por ejemplo), `usuarios` lo escribe
  completo, lo cuenta (`revocaciones_fallidas`) y la sesión se cierra igual en
  `usuarios`, pero el programa que conserve el canal de `archivos` sigue
  pudiendo usarlo. Si el propio `archivos` se reinicia, todas sus conexiones
  desaparecen y con ellas las sesiones que las tenían.
- **El origen de un intento lo dice quien abre la conexión.** El servicio no
  puede saber de dónde viene de verdad un intento: confía en el texto de
  origen que pone el programa que abrió la conexión (una terminal, un
  servicio de red con la dirección del otro lado) y en la raíz de la conexión.
  Un programa que reparte la misma conexión entre desconocidos sin ponerles
  su propio origen los junta en uno solo; uno que cambia de texto en cada
  intento se salta la espera (cada intento le sigue costando una derivación de
  Argon2id). Quien administra puede vigilar los fallos anotados por cuenta
  (`fallos` y `espera_restante_ms` de `info_usuario`).
- **Los fallos son de memoria**: al reiniciar `usuarios` empiezan de cero.
- **La base está en lo temporal de `archivos`** del servicio: se pierde al apagar y el servicio vuelve a crear la del dueño
  (sin contraseña) la próxima vez. Quien arranque `usuarios` sobre un
  volumen con la base real la cargará.
- **La política se guarda con la base**; la de fábrica solo vale al crear una
  base nueva o si falta el archivo `politica`. Las contraseñas derivadas con
  otros parámetros siguen valiendo y se renuevan al entrar.
- **Guardado síncrono**: la base se escribe y se vacía en cada cambio; el
  servicio no se suscribe a eventos de energía. Si el volumen falla, el cambio
  se deshace y el error se muestra completo.
- **El costo de entrar**: con los parámetros por omisión cada intento gasta
  19 MiB y varias decenas de milisegundos o más (según la máquina); mientras
  deriva, el servicio no atiende a otros. Es el costo que se paga a propósito.
- **Los hilos de Argon2id comparten memoria sin candados**: es correcto por
  cómo está hecho el algoritmo (ver [cripto](cripto.md)); no
  conviene tocarlo sin repetir el vector del RFC con varios carriles.
- **Los vectores de los RFC** son la única comprobación de que el algoritmo es
  el de verdad: si fallan en la máquina real, ninguna contraseña guardada con
  esa versión es buena.
- Otros servicios deben presentar el **testigo** y no pedir al programa que
  «diga» quién es; confiar en lo que un cliente declara es dejar la identidad
  en manos de quien la quiere falsificar.

## Pruebas
La sección `servicio_usuarios` de [inicio](inicio.md), que lanza su propio
`archivos.elf` (raíz en memoria) y `usuarios.elf` y los ejercita por sus
canales, sin tocar el servicio `disco`:
- **Primitivas**: BLAKE2b-512 de «abc» (RFC 7693, apéndice A) y el vector de
  Argon2id del RFC 9106 (5.3) con 4 carriles en 4 hilos, comparando también el
  resumen previo y los bloques de cada pasada que publica el RFC; repetir la
  derivación da lo mismo; etiquetas largas; parámetros que no sirven; sal
  distinta en cada derivación; textos guardados inválidos; comparación en
  tiempo constante; hexadecimal; lo que cuesta derivar con los parámetros de
  verdad.
- **Arranque sin base**: archivos y permisos de la base, dueño y servicio, el
  directorio de inicio del dueño y que quedó en la raíz en memoria.
- **Dueño y primera contraseña**: entra sin contraseña porque se marcó así,
  se pone una y ya no entra sin ella; no se escribe en claro.
- **Política**: valores inválidos rechazados, cambio de la política y que
  queda escrita en su archivo.
- **Altas**: números únicos desde 1000, nombres inválidos, números en uso,
  directorios de inicio, grupos, miembros, grupo en uso, renombrar.
- **Entrar**: contraseña correcta y mala, usuario inexistente (mismo error),
  cuenta sin contraseña, cuenta del servicio, sin contraseña por marca,
  grupos adicionales en la credencial.
- **Bloqueo**: tres fallos de un origen y espera de ese origen aun con la
  contraseña buena; la dueña entra sin esperar desde otro origen mientras
  tanto; intentar durante la espera no la alarga; la espera se duplica y llega
  a un tope; otra cuenta no se afecta; un nombre inventado se castiga igual;
  el texto de origen se valida; quien administra levanta las esperas.
- **Bloqueada y vencimientos**: cuenta bloqueada (cierra sus sesiones), cuenta
  vencida, contraseña vencida cambiada sin sesión, vigencia en días.
- **Cambio de contraseña**: vieja incorrecta, largo mínimo, la de otro sin
  derecho, renovación de parámetros al entrar, y cerrar las demás sesiones
  (con sesión, sin sesión y fijada por quien administra) con su conexión con
  `archivos` revocada.
- **Archivos y permisos**: archivos de cada usuario con su dueño y grupo,
  accesos ajenos negados, no poder tomar otra credencial ni la base.
- **Grupos**: acceso por grupo, no miembro negado, la credencial se fija al
  entrar.
- **Cambiar de usuario**: con contraseña, con permiso de un grupo, el dueño
  pide más, quitar el permiso vale al instante.
- **Administrar no es ser dueño**: guardas contra la escalada.
- **Derechos con nombre**: de usuario y de grupo, el dueño los tiene todos,
  quitarlos vale al instante.
- **Testigos**: reconocer a dos programas, derechos, restricciones, canales
  ajenos y conexiones anónimas.
- **Salir**: la sesión, el testigo y la conexión con `archivos` (con lo que
  tenía abierto, mapeado y una copia de su conexión) dejan de valer y el error
  lo dice; cerrar la conexión con `usuarios` hace lo mismo.
- **Baja**: cierra la sesión y revoca su conexión con `archivos`, no reutiliza
  el número, sus archivos siguen con su número.
- **Lo guardado**: se lee de vuelta con el formato, sin contraseñas en claro,
  con la política, sin fallos guardados; rechaza bases y políticas inválidas.
- **Segundo arranque** sobre la misma base: contraseñas, números, derechos y
  **política** siguen, y la política que sobrevivió se cumple.
- **Estadísticas** de `usuarios` y de `archivos` (revocaciones).
