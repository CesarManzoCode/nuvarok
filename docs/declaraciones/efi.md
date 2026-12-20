---
id: efi
tipo: declaracion
capa: base
codigo: nucleo/src/efi.rs
depende_de: [nucleo, comun, arranque, memoria, cpu, sinc, registro, tareas, pila-sombra]
decisiones: [D-011, D-021, D-029, D-031, D-035, D-045]
errores: []
zonas_protegidas:
  - ruta: nucleo/src/efi.rs#restablecer
    huella: ""
    motivo: "La llamada al firmware: interrupciones apagadas, una a la vez, tabla maestra en CR3, estado vectorial inicial y la CR3 de antes si vuelve. Quitar cualquiera de esas cosas deja al firmware corriendo en un estado que la especificación no admite."
  - ruta: nucleo/src/efi.rs#con_firmware
    huella: ""
    motivo: "La llamada a las variables, que vuelve a modo usuario: además de lo de `restablecer`, guarda y restaura el estado vectorial del hilo, corre en la pila propia y toma `TURNO` y `EN_USO`. Sin el guardado, el programa vuelve con sus registros vectoriales cambiados por el firmware; sin la pila propia o sin la exclusión, dos llamadas se pisan."
  - ruta: nucleo/src/efi.rs#en_pila
    huella: ""
    motivo: "Cambio de pila en ensamblador: rsp se guarda en r12 y se restaura; un registro mal declarado corrompe la pila del hilo."
---

# efi

Servicios de ejecución de UEFI en el núcleo: `ResetSystem`, como respaldo del
reinicio y del apagado de `energia`, y las variables del firmware (NVRAM),
que los programas leen, escriben, enumeran y borran con un recurso
`VariablesEfi`. Se construye según [D-029](../decisiones/D-029.md), con
principios de los grandes y sin su código ([D-011](../decisiones/D-011.md),
[D-045](../decisiones/D-045.md)); datos de la especificación en
[I-007](../investigacion/externa/I-007.md) y, los de las variables, en
[I-016](../investigacion/externa/I-016.md).

La base solo reparte el hardware ([D-021](../decisiones/D-021.md)): la NVRAM
es memoria del firmware, así que el núcleo la entrega tal cual, sin decidir
qué variables existen ni qué significan. Nada de Linux entra aquí
([D-031](../decisiones/D-031.md)): no hay `efivarfs` ni formato de archivos;
eso lo arma la personalidad encima de estas llamadas.

## Qué hace y qué promete

### Lo que deja el cargador
El cargador (declaración `arranque`) mapea cada región con
`EFI_MEMORY_RUNTIME` en la zona EFI (`disposicion::ZONA_EFI_INICIO` a
`ZONA_EFI_FIN`) con un solo desplazamiento y W^X, llama a
`SetVirtualAddressMap` y entrega en `InfoArranque.tabla_sistema_efi` la
dirección virtual nueva de la tabla del sistema (0 si no pudo). La tabla
maestra copia la zona EFI como el resto de la mitad alta, así que se ve en
todos los espacios; `memoria::proteccion` solo le pone GLOBAL y no le cambia
los permisos.

### Orden de uso
`efi::iniciar(info)` en `main.rs`, después de `memoria::iniciar` (lee la zona
EFI con la tabla maestra) y antes de `memoria::liberar_datos_arranque` (lee
`InfoArranque`). Su error se tolera: el núcleo sigue sin UEFI.

### Interfaz
- `iniciar(&InfoArranque) -> Result<(), Error>`: valida la tabla del sistema
  y la de servicios de ejecución en la zona EFI (cada página mapeada en la
  maestra, firma `IBI SYST` / `RUNTSERV`, tamaño de cabecera entre el mínimo
  que llega al campo usado y 4096, y CRC32 con el campo del CRC en cero) y
  copia la entrada de `ResetSystem`, que tiene que caer en una página
  ejecutable de la zona EFI. Errores: `NoSoportado` (el cargador no dejó
  servicios), `FormatoInvalido` (con el detalle en el registro), `YaExiste`.
  Copia también `GetVariable`, `GetNextVariableName` y `SetVariable` (las
  tres en páginas ejecutables de la zona EFI) y, si la tabla es de UEFI 2.0 o
  posterior y mide al menos 136 bytes, `QueryVariableInfo`; reserva la pila
  de las variables (64 KiB). Si alguna de las tres no es código de la zona
  EFI o no hay memoria para la pila, lo dice en el registro y sigue sin
  variables (el reinicio y el apagado quedan). El registro dice si hay
  variables y si hay `QueryVariableInfo`.
- `disponible() -> bool`.
- `olvidar_servicios()`: el núcleo deja de llamar al firmware para siempre
  en este arranque (`disponible()` pasa a `false`). La usa la hibernación
  cuando, al restaurar una imagen, el cargador avisa que
  `SetVirtualAddressMap` no aceptó el mismo mapa virtual de antes
  (declaración [hibernacion](hibernacion.md)): las entradas copiadas al
  iniciar apuntarían a código que ya no está donde se espera.
- `reiniciar(frio: bool) -> Result<Infallible, Error>`: `ResetSystem` frío o
  caliente.
- `apagar() -> Result<Infallible, Error>`: `ResetSystem(EfiResetShutdown)`.
- Las dos solo vuelven si no reiniciaron: `NoSoportado` (sin servicios),
  `Ocupado` (otra llamada en curso) o `Hardware` (`ResetSystem` volvió).

### Variables (NVRAM)
- `NombreEfi::nuevo(&[u16])`: nombre en UTF-16 sin el 0 final, no vacío, sin
  0 en medio (`ArgumentoInvalido`) y de hasta `variable_efi::MAX_NOMBRE`
  (1024) unidades (`FueraDeRango`); el núcleo le pone el 0 final.
- `leer_variable(&NombreEfi, &GuidEfi, capacidad) -> Result<LecturaVariable, Error>`:
  `GetVariable` con un búfer del núcleo de `capacidad` bytes (acotada a
  `variable_efi::MAX_DATOS`, 128 KiB). `Datos(bytes, atributos)` o
  `NoCabe(tamaño)`; un tamaño mayor que `MAX_DATOS` es `FueraDeRango`.
- `escribir_variable(&NombreEfi, &GuidEfi, atributos, &[u8])`: `SetVariable`.
  Solo acepta los bits de atributos que define UEFI
  (`variable_efi::CONOCIDOS`, si no `ArgumentoInvalido`) y hasta `MAX_DATOS`
  bytes (`FueraDeRango`). Cuáles atributos son válidos para cada variable lo
  decide el firmware, no el núcleo: después de salir del firmware, UEFI solo
  deja escribir variables con `NO_VOLATIL` y `ACCESO_EJECUCION`. Sin datos y
  sin `AGREGAR`, UEFI borra la variable.
- `borrar_variable(&NombreEfi, &GuidEfi)`: `SetVariable` sin atributos y sin
  datos.
- `siguiente_variable(Option<(&NombreEfi, &GuidEfi)>) -> Result<(Vec<u16>, GuidEfi), Error>`:
  `GetNextVariableName` con un búfer de `MAX_NOMBRE + 1` unidades; `None` da
  la primera; `NoEncontrado` al terminar; un nombre más largo que el máximo es
  `FueraDeRango` (con aviso en el registro).
- `info_variables(atributos) -> Result<InfoVariablesEfi, Error>`:
  `QueryVariableInfo`; `NoSoportado` si el firmware no lo tiene.
- Todas devuelven `NoSoportado` si no hay servicios de variables y `Ocupado`
  si `restablecer` está en curso.
- `EFI_STATUS` → `Error`: `NOT_FOUND` → `NoEncontrado`, `BUFFER_TOO_SMALL` →
  `BuferChico` (o `NoCabe`), `INVALID_PARAMETER` → `ArgumentoInvalido`,
  `UNSUPPORTED` → `NoSoportado`, `OUT_OF_RESOURCES` → `SinRecursos`,
  `WRITE_PROTECTED`, `ACCESS_DENIED` y `SECURITY_VIOLATION` → `SinDerechos`,
  `DEVICE_ERROR` y cualquier otro → `Hardware`. Todo lo que no es
  `NOT_FOUND` ni `BUFFER_TOO_SMALL` queda en el registro con el código crudo
  del firmware, el servicio y el nombre de la variable
  ([D-035](../decisiones/D-035.md)).

### Llamadas de los programas
Los manejadores están en `nucleo/src/llamadas/efi.rs` (declaración
`llamadas`); la interfaz exacta, en `comun::llamadas`. Todas exigen un
recurso `TipoRecurso::VariablesEfi` o el raíz (`objetos::recurso::exigir`;
`SinDerechos` con un recurso de otra parte), como el resto de las partes
privilegiadas: quien no recibió esa parte no toca la NVRAM.
- `EfiVariableLeer`, `EfiVariableEscribir`, `EfiVariableSiguiente`,
  `EfiVariableBorrar` y `EfiVariablesInfo` (sus números, en la declaración
  [nucleo](nucleo.md)).
- El nombre viaja en `NombreVariableEfi` (puntero y largo en unidades
  UTF-16, y `GuidEfi`). Los datos y el nombre se copian a búferes del núcleo
  antes de llamar al firmware y el resultado se copia a usuario después: el
  firmware nunca ve memoria de usuario.

### Cómo se llama al firmware para las variables (`con_firmware`)
Lo mismo que `restablecer` (interrupciones apagadas, `EN_USO`, tabla maestra
en CR3 con PCID 0, FNINIT y MXCSR 0x1F80, la CR3 de antes al volver), y
además, porque el hilo vuelve a modo usuario:
- `TURNO` (un `Cerrojo`): un solo hilo llama a la vez; los demás duermen
  hasta su turno en vez de recibir `Ocupado`.
- El estado vectorial del hilo se guarda en su área antes de llamar y se
  restaura después (`tareas::con_area_vectorial`): el programa vuelve con sus
  registros vectoriales y su MXCSR intactos, como promete la interfaz.
- El firmware corre en una pila propia de 64 KiB (`en_pila`), no en la del
  hilo (16 KiB): no depende de cuánto le queda al hilo.
- Los GUID van alineados a 8 bytes, como pide UEFI.

### Cómo se llama al firmware
Convención de Microsoft x64 (`extern "efiapi"`): Rust guarda lo que esa
convención no conserva y arma la pila con su alineación y su espacio de
resguardo. Antes de llamar: interrupciones apagadas, `EN_USO` tomado (una
llamada a la vez en todo el sistema), la tabla maestra en CR3 (PCID 0) y el
estado vectorial en sus valores iniciales (FNINIT y MXCSR 0x1F80). Si el
firmware vuelve, se restaura la CR3 de antes y las interrupciones.

## Se toca libremente
- Mensajes del registro.
- `TABLA_MAXIMA`, mientras alcance para las tablas de UEFI.
- `TAMANO_PILA`, mientras sobre para el firmware.

## No tocar sin revisar
- `nucleo/src/efi.rs#restablecer`: ver el motivo arriba. El estado
  vectorial del hilo de usuario de la CPU que llama se pierde (el núcleo no
  usa registros vectoriales y no se guarda): por eso solo se llama en caminos
  que no vuelven a modo usuario.
- `nucleo/src/efi.rs#con_firmware`: ver el motivo arriba. Solo se llama desde
  un hilo de usuario (las llamadas de los programas):
  `tareas::con_area_vectorial` no admite hilos del núcleo. `TURNO` se toma
  con interrupciones encendidas y antes que `EN_USO`.
- `nucleo/src/efi.rs#en_pila`: ver el motivo arriba.

## Dónde tener más cuidado
- Quien llame a `reiniciar` o `apagar` detiene antes las demás CPU (lo hace
  `energia`); `EN_USO` solo impide dos llamadas a la vez, no protege a las
  demás CPU de lo que haga el firmware con el hardware.
- `reiniciar` y `apagar` no escriben en el registro del núcleo: corren con
  las demás CPU detenidas y su candado pudo quedar tomado.
- Si el firmware no publicó la tabla de atributos de memoria, el cargador
  mapea sus imágenes de ejecución como código (R+X): si `ResetSystem` escribe
  en los datos de su imagen, el resultado es un fallo de página dentro de la
  zona EFI, que la pantalla de fallos muestra completo
  ([D-035](../decisiones/D-035.md)). El cargador dice en pantalla si la tabla
  existía.
- El firmware solo puede tocar lo que está en la zona EFI: no hay identidad
  de la memoria física. Un firmware que use direcciones físicas después de
  `SetVirtualAddressMap` falla con un fallo de página.
- Corre sobre la pila del hilo que llama.
- `iniciar` no acepta una `tabla_sistema_efi` fuera de la zona EFI (por
  ejemplo, la dirección física que entregaba un cargador anterior).
- Una llamada a las variables tiene la CPU con interrupciones apagadas lo
  que tarde el firmware. Leer es rápido; escribir en la memoria flash puede
  tardar decenas de milisegundos, y más si el firmware reorganiza su almacén.
  Mientras tanto esa CPU no atiende interrupciones ni vaciados de TLB de las
  demás, que la esperan. El vigilante de bloqueos salta a los 10 s.
- Escribir variables no volátiles gasta la memoria flash del firmware y
  llenar su almacén puede dejar a la máquina sin poder guardar opciones de
  arranque: el núcleo no lo limita (lo decide el dueño del recurso), pero
  `EfiVariablesInfo` dice cuánto queda.
- Un firmware que escriba fuera de sus regiones o use direcciones físicas
  durante `GetVariable` o `SetVariable` termina en un fallo de página dentro
  de la zona EFI, que la pantalla de fallos muestra completo
  ([D-035](../decisiones/D-035.md)); con la tabla maestra en CR3 la mitad
  baja no está mapeada, así que no puede escribir en la memoria de un
  programa.

- Cada llamada a un servicio de tiempo de ejecución corre dentro de
  `pila_sombra::sin_pila_sombra`: el firmware no promete respetar la pila
  sombra del núcleo ([pila-sombra](pila-sombra.md)).

## Pruebas
Ninguna corrida todavía en la máquina real. Lo que hay que verificar,
arrancando desde USB:
- El cargador muestra las regiones de ejecución mapeadas, si había tabla de
  atributos y la dirección virtual de la tabla del sistema; el núcleo
  registra «servicios de ejecución de UEFI … listos», con «variables sí» y si
  hay `QueryVariableInfo`.
- Reinicio con el registro de la FADT deshabilitado a propósito: lo hace
  `ResetSystem`.
- Apagado con S5 forzado a fallar: lo hace `ResetSystem(EfiResetShutdown)`.

`inicio` tiene la sección «firmware: variables de UEFI»
(`usuario/inicio/src/pruebas/efi.rs`), que usa un recurso `VariablesEfi`
derivado del raíz:
- `EfiVariablesInfo` para variables no volátiles: almacén total, libre y
  variable máxima; lo libre no pasa del total.
- `EfiVariableSiguiente`: recorre todas las variables, exige al menos una y
  ninguna repetida, muestra las primeras 16 con su GUID y cuenta las del GUID
  global de UEFI.
- `EfiVariableLeer` de `BootCurrent`, `BootOrder`, `Timeout`, `SecureBoot` y
  `PlatformLang` (GUID global): muestra tamaño, atributos y bytes
  (`BootOrder` como lista de `Boot####`); exige `ACCESO_EJECUCION` en lo leído
  y al menos una presente.
- Variable propia `NuvarokPrueba` con un GUID propio de la prueba: la borra
  si quedó de una corrida cortada; la escribe con `NV|BS|RT`, la lee (datos y
  atributos iguales), la busca en la enumeración, pide con búfer de 4 bytes
  (`BuferChico` con el tamaño exacto), le agrega datos con `AGREGAR` y los lee
  (si el firmware no admite agregar, lo dice); después la borra siempre,
  aunque algo haya fallado en medio, y comprueba que ya no se lee ni se
  enumera. La prueba no deja ninguna variable nueva en la máquina.
- Errores: variable inexistente al leer y al borrar (`NoEncontrado`), nombre
  con 0 en medio y vacío (`ArgumentoInvalido`), nombre más largo que el máximo
  y datos más grandes que el máximo (`FueraDeRango`), atributos fuera de los
  de UEFI (`ArgumentoInvalido`), recurso de otra parte (`SinDerechos`),
  manija que no existe (`ManijaInvalida`), y al final que la variable de
  prueba no quedó escrita.
- Estado vectorial: pone una marca en xmm15 y un MXCSR con otro redondeo,
  llama a `EfiVariableLeer` (que entra al firmware) y exige los dos intactos.

Fecha de esta declaración: 2026-12-19; actualizada el 2026-12-20.
