---
id: usuarios
tipo: declaracion
capa: pieza
codigo: usuario/usuarios
depende_de: [comun, biblioteca, archivos]
decisiones: [D-011, D-017, D-021, D-029, D-030, D-031, D-035, D-045]
errores: []
zonas_protegidas:
  - ruta: usuario/usuarios/src/argon2.rs#argon2id
    huella: ""
    motivo: "Argon2id (RFC 9106) escrito en el proyecto: el relleno de la memoria, la elección de la referencia, la compresión y el resumen final. Un error de un solo índice no falla al compilar: da otra etiqueta, y entonces las contraseñas guardadas dejan de coincidir con el algoritmo (y con cualquier otra implementación) o, peor, la derivación queda más barata de lo que el parámetro promete. Se comprueba contra el vector del RFC en la sección de pruebas de inicio."
  - ruta: usuario/usuarios/src/blake2b.rs#comprimir
    huella: ""
    motivo: "BLAKE2b (RFC 7693), de la que depende toda la derivación. Mismo riesgo que Argon2id: un error de rotación o de permutación da otro resumen sin avisar."
  - ruta: usuario/usuarios/src/contrasenas.rs#verificar
    huella: ""
    motivo: "Texto guardado de la contraseña, comparación en tiempo constante, derivación «de mentira» para cuentas que no existen y renovación de parámetros. Comparar con `==` o salir en el primer byte distinto revela la etiqueta por el tiempo; cambiar el texto guardado deja sin entrar a todos los usuarios."
  - ruta: usuario/usuarios/src/servicio.rs#autenticar
    huella: ""
    motivo: "Decide quién entra: contraseña, bloqueo con espera, cuenta bloqueada o vencida y el mismo error para usuario inexistente y contraseña mala. Es la puerta de toda identidad del sistema; una comprobación omitida entrega una cuenta."
  - ruta: usuario/usuarios/src/servicio.rs#exigir_dueno
    huella: ""
    motivo: "Las guardas contra la escalada de derechos: solo el dueño de la máquina (o quien tiene `maquina.dueno`) da ese derecho, toca los datos o la contraseña del dueño o mete gente en un grupo que lo da. Aflojarlas deja que quien administra usuarios se haga dueño de la máquina."
  - ruta: usuario/usuarios/src/servicio.rs#abrir_sesion
    huella: ""
    motivo: "Entrega la conexión con `archivos` de una sesión. Quién da cuál credencial (la del dueño sale de la conexión del dueño; las demás, de una conexión delegada) es lo que impide que un programa corra con una identidad que no es la suya."
  - ruta: usuario/usuarios/src/servicio.rs#op_verificar
    huella: ""
    motivo: "Reconoce un testigo o una conexión presentada por otro servicio por el identificador del objeto del núcleo (`id_relacionado`), no por lo que el cliente diga. Es lo que permite a otro servicio saber quién es un programa sin recibir su sesión."
  - ruta: usuario/usuarios/src/formato.rs#base
    huella: ""
    motivo: "El formato de los archivos de la base (escapes, campos, marcas y contadores). El servicio se niega a arrancar con una base que no entiende; cambiar un campo sin leer lo viejo deja a todos los usuarios guardados fuera."
  - ruta: usuario/usuarios/src/protocolo.rs#formas
    huella: ""
    motivo: "La forma en bytes de peticiones y respuestas, números de operación y de error: la comparten el servicio, su cliente y cualquier servicio que le hable. Cambiar un campo o un número rompe a todos sin que el compilador lo note."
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
cuenta y de la contraseña, vigencia, fallos y última entrada) y grupos
(número, nombre, miembros, derechos). Se guarda con el propio servicio de
archivos, nunca por un disco directo:

- directorio `/sistema/usuarios` (dueño: la cuenta del servicio, 1:1; permisos
  `0o700`) con dos archivos de texto (`0o600`): `usuarios` y `grupos`. Cada
  línea es un registro de campos separados por `:` al estilo de `passwd` y
  `group`, con un encabezado (`#nuvarok-usuarios 1 siguiente=N`) que lleva
  el contador de números; los `\`, `:` y saltos de línea de los textos se
  escapan. El campo de contraseña es `x` (ninguna), `sin` (**sin contraseña
  por marca explícita**) o el texto derivado.
- cada cambio reescribe la base completa en archivos `.nuevo`, los vacía y los
  renombra sobre los viejos (primero `grupos`, luego `usuarios`); si guardar
  falla, el cambio en memoria se deshace y el error vuelve completo a quien
  lo pidió. Los contadores de fallos de contraseña son la excepción: se
  aplican aunque guardar falle (el bloqueo vale más que la persistencia) y el
  error se muestra por pantalla.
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

**Contraseñas** (`argon2.rs`, `blake2b.rs`, `contrasenas.rs`). Derivación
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
no diga qué cuentas existen. Los carriles se llenan en orden (el resultado es
el mismo; solo cuesta más tiempo con `p > 1`).

**Política** (`Politica`; la cambia quien administra; no se guarda): intentos
antes del bloqueo (5), espera inicial (10 s, se duplica con cada fallo de
más, tope 15 min), largo mínimo de la contraseña (8) y parámetros de
derivación. Pasados los intentos, **ni la contraseña correcta entra** hasta
cumplirse la espera (`Esperar(ms)`), que se levanta sola; quien administra
también puede reiniciar los fallos. Se pueden marcar vencimientos (de la
cuenta y de la contraseña, con vigencia en días): una contraseña vencida no
entra pero se cambia sin sesión con la vieja (`ContrasenaVencida`).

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
  sesión y sus testigos. Con la misma conexión se puede volver a entrar.
- las conexiones sin sesión (anónimas) devuelven `SinSesion`; los errores de
  nombre y contraseña son **el mismo** para no decir cuál falló.

**Derechos con nombre.** Cadenas `servicio.accion` que tiene un usuario o un
grupo. Los de este servicio: `usuarios.administrar`, `usuarios.suplantar`,
`maquina.dueno`; por convención, `maquina.apagar` y `volumenes.montar` para
otros servicios, que definen los suyos sin tocar este. Otros servicios los
consultan por una sesión (`tiene_derecho`, `derechos`, `verificar`). Guardas
contra la escalada: solo el dueño o quien tiene `maquina.dueno` da ese
derecho, cambia los datos o la contraseña del dueño, o agrega miembros o
grupo principal a un grupo que lo lleva. Quitar un derecho vale al instante.

**Listo para lo que viene.** El «super sudo» y el anclaje de seguridad (punto
21) no están hechos, a propósito: toda decisión pasa ya por una sesión, una
contraseña o un derecho con nombre, que es donde se les colgará.

Errores (`ErrorUsuarios`, con texto): `Credenciales`, `Esperar(ms)`,
`CuentaBloqueada`, `CuentaVencida`, `ContrasenaVencida`, `SinSesion`,
`YaHaySesion`, `SinDerecho`, `NoExiste`, `YaExiste`, `NombreInvalido`,
`NumeroEnUso`, `NumerosAgotados`, `EnUso`, `EsDueno`, `ContrasenaCorta(min)`,
`Invalido`, `Almacen`, `Derivacion`, `Archivos`.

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
- **`argon2.rs#argon2id` y `blake2b.rs#comprimir`**: la derivación. Hay que
  volver a pasar el vector del RFC 9106 (sección 5.3) y el de BLAKE2b en la
  sección de pruebas de inicio antes de dar por buena cualquier edición.
- **`contrasenas.rs#verificar`**: comparación en tiempo constante, derivación
  de mentira y texto guardado.
- **`servicio.rs#autenticar`, `#exigir_dueno`, `#abrir_sesion` y
  `#op_verificar`**: quién entra, quién puede cambiar a quién, quién recibe qué
  credencial y cómo se reconoce a un programa. Una regla omitida entrega
  identidades.
- **`formato.rs#base`** y **`protocolo.rs#formas`**: lo guardado y lo que se
  dicen el servicio y sus clientes.

## Dónde tener más cuidado
- **Una conexión con `archivos` ya entregada no se puede revocar.** El núcleo
  no revoca canales y `archivos` no tiene operación de cerrar una conexión
  ajena. `SALIR` termina la sesión en `usuarios` (dejan de contestar y se
  cierran los testigos), pero quien conserve la manija del canal de `archivos`
  sigue con esa credencial hasta soltarla. Una sesión debe entregarse solo
  a un programa que se vaya a cerrar con ella.
- **Bloquear por intentos permite bloquear a otro a propósito** (basta
  conocer su nombre) y la espera revela que la cuenta existe; no hay límite
  por origen. El dueño de la máquina tampoco está exento de la espera.
- **La base está en lo temporal de `archivos`** del servicio: se pierde al apagar y el servicio vuelve a crear la del dueño
  (sin contraseña) la próxima vez. Quien arranque `usuarios` sobre un
  volumen con la base real la cargará.
- **La política no se guarda**: al reiniciar el servicio vuelve a la de
  fábrica. Las contraseñas derivadas con otros parámetros siguen valiendo y
  se renuevan al entrar.
- **Guardado síncrono**: la base se escribe y se vacía en cada cambio; el
  servicio no se suscribe a eventos de energía. Si el volumen falla, el cambio
  se deshace y el error se muestra completo.
- **El costo de entrar**: con los parámetros por omisión cada intento gasta
  19 MiB y varias decenas de milisegundos o más (según la máquina); mientras
  deriva, el servicio no atiende a otros. Es el costo que se paga a propósito.
- **Argon2id sin carriles en paralelo**: `p > 1` es correcto pero más lento.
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
- **Primitivas**: BLAKE2b-512 de «abc» (RFC 7693) y el vector de Argon2id del
  RFC 9106 (5.3); etiquetas largas; parámetros que no sirven; sal distinta en
  cada derivación; textos guardados inválidos; comparación en tiempo
  constante; hexadecimal; lo que cuesta derivar con los parámetros de verdad.
- **Arranque sin base**: archivos y permisos de la base, dueño y servicio, el
  directorio de inicio del dueño y que quedó en la raíz en memoria.
- **Dueño y primera contraseña**: entra sin contraseña porque se marcó así,
  se pone una y ya no entra sin ella; no se escribe en claro.
- **Política**: valores inválidos rechazados y cambio de la política.
- **Altas**: números únicos desde 1000, nombres inválidos, números en uso,
  directorios de inicio, grupos, miembros, grupo en uso, renombrar.
- **Entrar**: contraseña correcta y mala, usuario inexistente (mismo error),
  cuenta sin contraseña, cuenta del servicio, sin contraseña por marca,
  grupos adicionales en la credencial.
- **Bloqueo**: tres fallos y espera aun con la contraseña buena, se cumple y
  entra, la espera se duplica, quien administra la levanta.
- **Bloqueada y vencimientos**: cuenta bloqueada (cierra sus sesiones), cuenta
  vencida, contraseña vencida cambiada sin sesión, vigencia en días.
- **Cambio de contraseña**: vieja incorrecta, largo mínimo, la de otro sin
  derecho, renovación de parámetros al entrar.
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
- **Salir**, **baja**, **lo guardado** (se lee de vuelta con el formato, sin
  contraseñas en claro, rechaza bases inválidas), **segundo arranque** sobre
  la misma base y **estadísticas**.
