---
id: efi
tipo: declaracion
capa: base
codigo: nucleo/src/efi.rs
depende_de: [nucleo, comun, arranque, memoria, cpu, sinc, registro]
decisiones: [D-011, D-029, D-035, D-045]
errores: []
zonas_protegidas:
  - ruta: nucleo/src/efi.rs#restablecer
    huella: ""
    motivo: "La llamada al firmware: interrupciones apagadas, una a la vez, tabla maestra en CR3, estado vectorial inicial y la CR3 de antes si vuelve. Quitar cualquiera de esas cosas deja al firmware corriendo en un estado que la especificación no admite."
---

# efi

Servicios de ejecución de UEFI en el núcleo: hoy solo `ResetSystem`, como
respaldo del reinicio y del apagado de `energia`. Se construye según
[D-029](../decisiones/D-029.md), con principios de los grandes y sin su código
([D-011](../decisiones/D-011.md), [D-045](../decisiones/D-045.md)); datos de la
especificación en [I-007](../investigacion/externa/I-007.md).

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
- `disponible() -> bool`.
- `reiniciar(frio: bool) -> Result<Infallible, Error>`: `ResetSystem` frío o
  caliente.
- `apagar() -> Result<Infallible, Error>`: `ResetSystem(EfiResetShutdown)`.
- Las dos solo vuelven si no reiniciaron: `NoSoportado` (sin servicios),
  `Ocupado` (otra llamada en curso) o `Hardware` (`ResetSystem` volvió).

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

## No tocar sin revisar
- `nucleo/src/efi.rs#restablecer`: ver el motivo arriba. El estado
  vectorial del hilo de usuario de la CPU que llama se pierde (el núcleo no
  usa registros vectoriales y no se guarda): por eso solo se llama en caminos
  que no vuelven a modo usuario.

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

## Pruebas
Pendientes; ninguna escrita todavía. Lo que hay que verificar en la máquina
real, arrancando desde USB:
- El cargador muestra las regiones de ejecución mapeadas, si había tabla de
  atributos y la dirección virtual de la tabla del sistema; el núcleo
  registra «servicios de ejecución de UEFI … listos».
- Reinicio con el registro de la FADT deshabilitado a propósito: lo hace
  `ResetSystem`.
- Apagado con S5 forzado a fallar: lo hace `ResetSystem(EfiResetShutdown)`.
