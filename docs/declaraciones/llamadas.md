---
id: llamadas
tipo: declaracion
capa: base
codigo: nucleo/src/llamadas/
depende_de: [nucleo, comun, cpu, objetos, avisos, tareas, memoria, reloj, registro, azar, consola, efi, depurador, programas]
decisiones: [D-016, D-029, D-031, D-035, D-045]
errores: [E-NUEVO-aparatos-2]
zonas_protegidas:
  - ruta: nucleo/src/llamadas/despacho.rs
    huella: ""
    motivo: "Despacho: la puerta de todo lo que pide un programa; decide si la llamada es del huésped, acota el número contra ejecución especulativa y elige el manejador."
---

# llamadas

La puerta única desde modo usuario: despacho, copias seguras entre usuario y
núcleo, y los manejadores de los dominios de manijas, objetos, tiempo,
comunicación y avisos. La interfaz es `comun::llamadas`.

## Qué hace y qué promete

Se construye según [D-029](../decisiones/D-029.md), con principios de Zircon y
seL4 y sin su código ([D-045](../decisiones/D-045.md)); ninguna llamada es
propia de Linux ([D-031](../decisiones/D-031.md)) y la personalidad Linux se
arma encima ([D-016](../decisiones/D-016.md)). Todo error vuelve al programa con
su código ([D-035](../decisiones/D-035.md)).

### Base (`llamadas`)
- `Salida { Valores(rax, rdx), MarcoCambiado }`, `Resultado`, `Manejador`,
  `argumentos`, `a_u32`, `a_largo`, `dejar_resultado` (tras un error deja
  `rdx` como lo puso el manejador: `BuferChico` le da sentido, y también
  `ProcesoManijaDar`, que ahí deja el valor nuevo de la manija que no pudo
  dar).
- `acotar_indice(indice, largo) -> usize`: `indice` si es menor que `largo`,
  0 si no, sin salto (`cmp`/`sbb`); se usa tras comprobar un índice de usuario.
- `usuario`: ver la declaración de [nucleo](nucleo.md).

### Despacho (`llamadas::despacho`)
- `despachar(&mut MarcoInterrupcion)`: cuenta la llamada en la CPU; si el
  hilo está en modo huésped, sale al anfitrión con `SalidaHuesped::Llamada`
  sin ejecutarla; si no, `NoSoportado` para números fuera de la tabla, acota
  el número y llama al manejador con un `match` de llamadas directas.
- La tabla nombra el manejador de cada `Llamada`
  (`dominio::nombre_en_serpiente`); `cubre_todas` hace que una `Llamada` sin
  manejador no compile.
- `cantidad(cpu) -> u64`: llamadas atendidas por esa CPU.

### Manejadores de esta pieza
- `objetos.rs`: `ManijaCerrar`, `ManijaDuplicar`, `ManijaReemplazar`,
  `ManijaInfo`, `ObjetoEsperar`, `ObjetoEsperarVarios` (1..=64; escribe las
  observadas también tras plazo vencido o interrupción),
  `ObjetoEsperarAsincrono` (objeto con `ESPERAR`, puerto con `ESCRIBIR`),
  `ObjetoCancelarEspera`, `ObjetoSenalar` (`SENALAR`), `ObjetoSenalarPar`
  (`SENALAR_PAR`), `ObjetoLeerPropiedad`, `ObjetoEscribirPropiedad`,
  `ConsolaEscribir` (hasta 4096 bytes; consola y una entrada de registro de
  nivel depurar por línea con el proceso), `RegistroLeer` (recurso
  `Registro`), `AzarObtener` (en trozos de 256 bytes que se borran),
  `AzarAgregar` (hasta 4096 bytes), `RecursoDerivar`.
  Ayudantes para otros dominios: `proceso_actual()`, `con_manijas(f)`,
  `agregar_manija(objeto)` (con sus derechos por defecto).
- Propiedades: `NOMBRE` (proceso o hilo; solo lectura: lo fija quien lo
  crea), `CODIGO_SALIDA` (proceso terminado; i64; solo lectura), `BASE_FS` y
  `BASE_GS` (hilo; u64: del hilo actual, las de la CPU; de otro, solo si está
  detenido, si no `EstadoIncorrecto`),
  `ID` (cualquier objeto; solo lectura), `PROPIEDAD_EXCEPCION_RESUELTA` (u64,
  0 o 1) y `PROPIEDAD_EXCEPCION_OPORTUNIDAD` (u64, solo lectura). Toda
  propiedad numérica mide 8 bytes (E-018). Leer con
  búfer chico: `BuferChico` y el tamaño en `rdx`; escribir exige el tamaño
  exacto. Las de solo lectura dan `NoSoportado` al escribirse.
- `tiempo.rs`: `RelojMonotonico`, `RelojPared` (0 si el reloj marca antes de
  1970), `RelojParedFijar` y `RelojParedAjustar` (recurso `Reloj`), `Dormir`
  (plazo absoluto; interrumpible), `TemporizadorCrear` (con
  `TEMPORIZADOR_AVISA` pide el hilo con `AVISAR` y un número 1..=63),
  `TemporizadorArmar`, `TemporizadorCancelar` (`ESCRIBIR`).
- `comunicacion.rs`: `CanalCrear`, `CanalEscribir` (`ESCRIBIR`),
  `CanalLeer` (`LEER`; si la copia a usuario falla el mensaje vuelve a la
  cola y las manijas salen de la tabla), `CanalLlamar` (`LEER|ESCRIBIR`;
  al menos 4 bytes; una respuesta que no cabe se descarta con `BuferChico`),
  `PuertoCrear` (opciones 0), `PuertoEsperar` (`LEER`; comprueba el búfer
  antes de sacar paquetes), `PuertoEncolar` (`ESCRIBIR`; el tipo queda
  `USUARIO`), `EventoCrear`, `ParEventosCrear`.
- `programas.rs`: `ProgramaCargar` (grupo con `ADMINISTRAR`, memoria con
  `LEER`; lee y valida los argumentos y copia el ELF antes de cargar; la
  carga la hace `programas`, ver su declaración). La manija del proceso entra
  en la tabla del llamador antes de arrancar el hilo; si no cabe, el programa
  no corre.
- `avisos.rs`: `AvisoConfigurar`, `AvisoMascara` (máscara anterior en
  `rdx`), `AvisoEnviar` y
  `AvisoEnviarProceso` (`AVISAR`; remitente = hilo actual), `AvisoVolver`,
  `AvisoPendientes` (máscara en `rdx`), `AvisoTomar`, `HuespedEntrar`, `HuespedExpulsar`
  (`AVISAR`), `RangoReparo`, `ProcesoCanalExcepciones` (depurador: `DEPURAR`;
  normal: `ADMINISTRAR`), `HiloCanalExcepciones` y `GrupoCanalExcepciones`
  (`ADMINISTRAR`).
- `efi.rs`: `EfiVariableLeer` (233; bytes en `rax`, atributos en `rdx`; si no
  cabe, `BuferChico` con el tamaño en `rdx`), `EfiVariableEscribir` (234),
  `EfiVariableSiguiente` (235; anterior con `largo_nombre = 0` da la
  primera; unidades del nombre en `rax`, GUID escrito aparte; si no cabe,
  `BuferChico` con las unidades en `rdx`; `NoEncontrado` al terminar),
  `EfiVariableBorrar` (236) y `EfiVariablesInfo` (237). Todas exigen el
  recurso `VariablesEfi` antes de leer nada de usuario; el nombre llega en
  `NombreVariableEfi` (largo en unidades UTF-16, sin el 0 final), y nombre y
  datos se copian al núcleo antes de llamar a `efi` (declaración `efi`).
  Escribir mira el largo contra `variable_efi::MAX_DATOS` antes de copiar.

## Se toca libremente
Los cuerpos de los manejadores mientras cumplan `comun::llamadas` y estos
contratos.

## No tocar sin revisar
- `despacho.rs`: la salida del huésped va antes de mirar el número; el
  número se compara con `CANTIDAD_LLAMADAS` y después se acota con
  `acotar_indice`; la tabla cubre todas las llamadas.

## Dónde tener más cuidado
- Ninguna copia a usuario con un `Candado` tomado.
- Un manejador que devuelve `BuferChico` escribe `marco.rdx` antes. Todo
  manejador cuyo error dice algo en `rdx` lo escribe antes del primer `?`: en
  la entrada, `rdx` es el tercer argumento (E-NUEVO-aparatos-2).
- Una estructura nueva de la interfaz que se copia entre usuario y núcleo
  (como `ArgumentosCarga`) entra en la lista de `Plano` de
  `llamadas/usuario.rs`; si no, `usuario::leer`/`escribir` no compilan.
- Un valor de éxito en `rax` nunca usa el bit 63 (se leería como error); lo
  que puede ocupar los 64 bits, como las máscaras de avisos, vuelve en `rdx`
  con `rax = 0`. `dejar_resultado` muestra en el registro la llamada que
  rompa esta regla y devuelve `Interno` (E-017).
- Un manejador que reemplaza el marco entero devuelve `MarcoCambiado`; la
  vuelta por SYSRET solo ocurre con `rcx == rip` y `r11 == rflags`.

## Pruebas
`inicio` llama cada número de la interfaz con argumentos buenos y malos
(manijas cerradas, de otro tipo, sin derechos, punteros no mapeados, números
fuera de la tabla) y muestra en pantalla lo que devuelve cada una y la cuenta
de llamadas por CPU.

Fecha de esta declaración: 2026-12-19.
