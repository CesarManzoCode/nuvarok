---
id: llamadas
tipo: declaracion
capa: base
codigo: nucleo/src/llamadas/
depende_de: [nucleo, comun, cpu, objetos, avisos, tareas, memoria, reloj, registro, azar, consola, efi, depurador, programas, estadisticas, errores, aparatos, seguridad, pila-sombra, volcado, nucleo-ancla]
decisiones: [D-016, D-029, D-031, D-035, D-045, D-059, D-065]
errores: [E-024, E-031]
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
  `rdx` como lo puso el manejador: solo `BuferChico` le da sentido).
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
  1970), `RelojParedFijar`, `RelojParedAjustar` y `RelojParedGuardar` (269,
  escribe el RTC; las tres con recurso `Reloj`), `Dormir`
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
- `avisos.rs`: `AvisoConfigurar`, `AvisoMascara` (máscara anterior en
  `rdx`), `AvisoEnviar` y
  `AvisoEnviarProceso` (`AVISAR`; remitente = hilo actual), `AvisoVolver`,
  `AvisoPendientes` (máscara en `rdx`), `AvisoTomar`, `HuespedEntrar`, `HuespedExpulsar`
  (`AVISAR`), `RangoReparo`, `ProcesoCanalExcepciones` (depurador: `DEPURAR`;
  normal: `ADMINISTRAR`), `HiloCanalExcepciones` y `GrupoCanalExcepciones`
  (`ADMINISTRAR`).
- `efi.rs`: `EfiVariableLeer` (bytes en `rax`, atributos en `rdx`; si no
  cabe, `BuferChico` con el tamaño en `rdx`), `EfiVariableEscribir`,
  `EfiVariableSiguiente` (anterior con `largo_nombre = 0` da la
  primera; unidades del nombre en `rax`, GUID escrito aparte; si no cabe,
  `BuferChico` con las unidades en `rdx`; `NoEncontrado` al terminar),
  `EfiVariableBorrar` y `EfiVariablesInfo`. Todas exigen el
  recurso `VariablesEfi` antes de leer nada de usuario; el nombre llega en
  `NombreVariableEfi` (largo en unidades UTF-16, sin el 0 final), y nombre y
  datos se copian al núcleo antes de llamar a `efi` (declaración `efi`).
  Escribir mira el largo contra `variable_efi::MAX_DATOS` antes de copiar.
- `estadisticas.rs`: `EstadisticasListar` (256; bytes en `rax`, cantidad de hijos
  en `rdx`) y `EstadisticasLeer` (257). Exigen el recurso `Estadisticas` (16)
  antes de leer nada de usuario; la ruta (hasta 256 bytes) se copia al núcleo
  antes de llamar a `estadisticas`; la respuesta se arma en un búfer del
  núcleo de hasta 256 KiB y se copia a usuario sin candado tomado; si no
  cabe, `BuferChico` con los bytes necesarios en `rdx`. Los argumentos se
  leen antes de poner `rdx` en 0 (E-031). Ver `estadisticas`.
- `errores.rs`: `ErroresContadores` (248), `ErroresSuscribir` (249; puerto
  con `ESCRIBIR`; generación sin el bit 63) y `ErroresAer` (250), que exigen
  el recurso `ErroresHardware` antes de leer nada de usuario, y
  `AparatoErrores` (251; aparato con `LEER`, puerto con `ESCRIBIR`).
  Detalle en las declaraciones `errores` y `aparatos`.
- `depuracion.rs`: `DepuracionConectar` (258; recurso, modo, *clave,
  capacidad → manija `TransporteDepuracion`, tipo de objeto 23; `rdx` =
  largo de la clave) exige el recurso `Depuracion` (17) antes de todo; modo
  `modo_depurador::MONITOR` o `GDB` (otro: `ArgumentoInvalido`), con el bit
  `modo_depurador::RED` si el transporte sale por la red: entonces, sin la
  opción de arranque `depuracion_red=<clave>`, `NoEncontrado` sin conectar
  nada; con capacidad menor que `MAX_CLAVE_DEPURACION_RED` (64),
  `ArgumentoInvalido` sin conectar nada; si no, conecta, escribe la clave en
  `*clave` (si la copia falla, suelta el transporte y devuelve el error) y
  su largo en `rdx`. Sin `RED`, los dos últimos argumentos no se leen y
  `rdx` = 0. Un solo transporte (`YaExiste`); tras una caída del núcleo,
  `EstadoIncorrecto`. Si agregar la manija falla, suelta el transporte. `DepuracionIntercambiar` (259; transporte con `LEER` y
  `ESCRIBIR`, entrada, salida, espera en ns): bytes escritos en la salida en
  `rax` y bytes de entrada tomados en `rdx`; copia la entrada al núcleo y
  reserva la salida antes de entrar a la parte sin interrupciones del
  depurador, y copia la salida a usuario después, sin nada tomado; a lo más
  `MAX_INTERCAMBIO_DEPURACION` (8192) bytes por sentido y 100 ms de espera;
  dos llamadas a la vez: `DebeEsperar`; un transporte que ya no es el
  conectado: `ParCerrado`. Lo que pasa con los bytes: declaración
  `depurador`.

- `energia.rs`: sus llamadas están en la declaración [energia](energia.md);
  `EnergiaAspm` (252) en [aspm](aspm.md) y `HibernacionPreparar`,
  `HibernacionLeer` y `HibernacionTerminar` (253 a 255, recurso
  `Hibernacion`, `TipoRecurso` 15) en [hibernacion](hibernacion.md); una
  imagen cuyo proceso dueño termina o cuyo recurso se cierra sin
  `HibernacionTerminar` la cancela el núcleo solo.
  `EnlaceAspm`, `PeticionHibernacion` e `InfoHibernacion` están en la lista
  de `Plano`. Con ellas la tabla queda llena: `CANTIDAD_LLAMADAS` = 256.

- `seguridad.rs`: `SeguridadLeer` (242), `SeguridadSuscribir` (243),
  `SeguridadInfo` (244), `SeguridadProbar` (245) con el recurso `Seguridad`
  (13) o el raíz, y `HiloPilaSombra` (246, hilo con `LEER`). Detalle en la
  declaración [seguridad](seguridad.md).
- `despacho` anota en el registro de seguridad cada llamada que termina en
  `SinDerechos` (`SIN_DERECHOS`) y cada llamada correcta de la lista
  `PRIVILEGIADAS` (`CAMBIO_PRIVILEGIADO`), con su número, rdi y rsi. Se mira en un
  mapa de bits que se arma al compilar desde esa lista.
  `DepuracionConectar` está en la lista: cada transporte del depurador que
  se conecta queda en el registro de seguridad.

- `ancla.rs`: `AnclaInfo` (270), `AnclaLevantar` (271), `MsrLeer` (272) y
  `MsrEscribir` (273), con el recurso `Ancla` o el raíz; `AnclaLevantar` y
  `MsrEscribir` están en `PRIVILEGIADAS`. Ver [nucleo-ancla](nucleo-ancla.md).
- `EnergiaMediciones` (290, en `energia.rs`; no está en `PRIVILEGIADAS` porque también lee: el cambio de un límite lo
  registra energía) y `MemoriaPolitica` (291, en `memoria.rs`).
- `MedicionAnotar` (275, sin recurso), `MedicionLeer` (276), `MedicionLlamadas` (277) y `MedicionEncender` (299), en
  `medicion.rs`: la grabación ([medicion](medicion.md)). `despachar` cuenta ahí cada llamada.
- `ConsolaInfo` (274, en `objetos.rs`, sin recurso): `rax` = columnas y `rdx` =
  filas de la región de texto, sin la barra. `ConsolaEscribir` deja en el
  registro el texto sin sus secuencias.

- `acpi.rs`: `AcpiEc` (294; operación de `operacion_ec`, dirección, valor y máscara → byte que había;
  toma el intérprete) y `EquipoSmbios` (295; copia la tabla SMBIOS, `BuferChico` con el largo), ambas
  con el recurso `Acpi`.
- `acpi.rs`: `AcpiAparatoInfo` (278; `rdx` = cantidad), `AcpiAparatoAbrir`
  (279), con el recurso `Acpi`; `AcpiAparatoEvaluar` (280, `ESCRIBIR`; con
  `BuferChico` el método ya corrió), `AcpiAparatoRecurso` (281, `MAPEAR`; la
  plantilla, `LEER`), `AcpiAparatoOperar` (282, `ESCRIBIR`) y
  `AcpiEspacioAtender` (283, `ADMINISTRAR`) sobre la manija `AparatoAcpi`
  (tipo 25); `AcpiReposoInfo` (284) con el recurso `Energia`. 279 y 283 están
  en `PRIVILEGIADAS`. Detalle en [aparatos](aparatos.md) y [energia](energia.md).
- `aparatos.rs`: `AparatoRanura` (285; el plazo es un instante; el puntero
  puede ser 0), `AparatoBarTamano` (286; tamaño 0 consulta) y
  `AparatoVirtuales` (287; `CONSULTAR_VIRTUALES` consulta). Exigen el recurso
  `Aparatos` o el raíz antes de leer nada más, duermen con la topología de
  [aparatos](aparatos.md) y están en `PRIVILEGIADAS`.
- `aparatos.rs`: `AparatoDireccionFisica` (297; aparato con `ESCRIBIR`, memoria contigua o
  física con `LEER`, desplazamiento en páginas y largo → dirección física). Para lo que un
  coprocesador del aparato lee sin pasar por la IOMMU. `NoSoportado` si la memoria puede
  moverse. Está en `PRIVILEGIADAS`.
- `aparatos.rs`: `AparatoReinicioPropio` (298; aparato con `ADMINISTRAR`, 0 antes y 1
  después): guarda y repone la configuración PCI de un dispositivo que se reinicia con sus
  propios registros. Dos veces 0, o 1 sin 0, es `EstadoIncorrecto`. Está en `PRIVILEGIADAS`.
  `CANTIDAD_LLAMADAS` = 299.

- `respaldo.rs`: respaldo de la memoria anónima (declaración
  [memoria](memoria.md)). `RespaldoCrear` (260; recurso, puerto con `ESCRIBIR`,
  clave, ranuras, prioridad → manija), que además deja al proceso crítico para
  la memoria; `RespaldoTomar` (261; pedidos entregados en `rax`) y
  `RespaldoCompletar` (262), hasta 1024 por llamada, con una página de búfer
  por cada uno (menos: `ArgumentoInvalido`), manija con `LEER` y `ESCRIBIR`.
  Tomar que falla a la mitad devuelve los ya entregados; completar se detiene
  en el primer resultado que no vale y los anteriores quedan terminados.
  `RespaldoInfo` (263, `LEER_PROPIEDADES`), `RespaldoRetirar` (264),
  `RespaldoPolitica` (265), `RespaldoExpulsar` (266; objetivo 0, proceso o
  grupo con `LEER_PROPIEDADES`; `EstadoIncorrecto` sin ningún respaldo) y
  `RespaldoExcluir` (267; volver a incluir a un proceso crítico es
  `EstadoIncorrecto`). 260, 265, 266 y 267 exigen el recurso `RespaldoMemoria`
  (18) o el raíz.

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
  la entrada, `rdx` es el tercer argumento (E-024); y los argumentos se leen
  antes de tocar `rdx` (E-031).
- Una estructura nueva de la interfaz que se copia entre usuario y núcleo
  (como `ProgramaCargado`) entra en la lista de `Plano` de
  `llamadas/usuario.rs`; si no, `usuario::leer`/`escribir` no compilan.
- Un valor de éxito en `rax` nunca usa el bit 63 (se leería como error); lo
  que puede ocupar los 64 bits, como las máscaras de avisos, vuelve en `rdx`
  con `rax = 0`. `dejar_resultado` muestra en el registro la llamada que
  rompa esta regla y devuelve `Interno` (E-017).
- Un manejador que reemplaza el marco entero devuelve `MarcoCambiado`; la
  vuelta por SYSRET solo ocurre con `rcx == rip` y `r11 == rflags`.

- `CANTIDAD_LLAMADAS` (en `comun`) es una más que la última. `ProcesadorInfo` (288) y `ProcesadorAtaques`
  (289) describen el procesador, son de solo lectura y no piden recurso ([cpu](cpu.md)). Una llamada nueva que cambie algo con un
  recurso privilegiado se agrega a `PRIVILEGIADAS` en `despacho.rs`.

## Pruebas
`inicio` llama cada número de la interfaz con argumentos buenos y malos
(manijas cerradas, de otro tipo, sin derechos, punteros no mapeados, números
fuera de la tabla) y muestra en pantalla lo que devuelve cada una y la cuenta
de llamadas por CPU.

Fecha de esta declaración: 2026-12-19; actualizada el 2026-12-20 (transporte del depurador, 258 y 259) y el
2026-12-21 (respaldo de la memoria, 260 a 267).
La sección «seguridad» de `inicio` usa las llamadas 242 a 246.

Fecha de esta declaración: 2026-12-20.
