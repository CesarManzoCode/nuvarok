---
id: hibernacion
tipo: declaracion
capa: base
codigo: nucleo/src/energia/hibernacion.rs, arranque/src/hibernacion.rs y comun/src/hibernacion.rs
depende_de: [nucleo, comun, arranque, energia, acpi, cpu, memoria, tareas, objetos, aparatos, efi, reloj, sinc, registro, azar, llamadas]
decisiones: [D-011, D-012, D-021, D-029, D-031, D-035, D-045]
errores: [E-047, E-048]
zonas_protegidas:
  - ruta: comun/src/hibernacion.rs#Encabezado
    huella: ""
    motivo: "La forma en bytes del encabezado, del índice y del buzón la comparten el núcleo que toma la imagen, el programa que la escribe y el cargador que la restaura, compilados por separado; un campo movido de un solo lado restaura con datos corridos. Todo cambio sube `VERSION`."
  - ruta: nucleo/src/energia/hibernacion.rs#tomar_instantanea
    huella: ""
    motivo: "Corre con todas las CPU estacionadas y las interrupciones apagadas: no puede tomar candados, reservar memoria ni escribir en el registro. Solo copia páginas en uso que no son del depósito a ranuras del depósito y anota su número."
  - ruta: arranque/src/hibernacion.rs#nuvarok_hibernacion_final_inicio
    huella: ""
    motivo: "La rutina final corre sin pila, copiada a una página segura, con tablas propias en identidad: no puede llamar a nada ni usar memoria que sea destino de una página de la imagen. Su contrato de salida es el de la entrada de S3 del núcleo (`rdi` = contexto, `rsi` = CR3)."
  - ruta: nucleo/src/energia/hibernacion.rs#revisar_dueno
    huella: ""
    motivo: "Cancela la imagen y descongela todo si su dueño (el proceso que la preparó o el recurso con que la pidió) desapareció sin terminarla. No debe cancelar una imagen con `ENTRAR` o `APAGAR` en curso (`entrando`); si deja de cancelar, los procesos quedan congelados para siempre. Los avisos que la despiertan (`proceso_terminado`, `recurso_cerrado`) corren donde no se puede dormir: solo comparan un número y despiertan al hilo."
  - ruta: arranque/src/hibernacion.rs#invalidar
    huella: ""
    motivo: "La única escritura del cargador en un disco: el primer bloque de la partición de hibernación de Nuvarok, con la firma `FIRMA_USADA`, solo si el identificador leído es el de la imagen hallada. Escribir en otro lugar, o no marcar la imagen antes de saltar, puede restaurar dos veces la misma imagen o dañar el disco."
---

# hibernacion

Hibernación (S4): el núcleo congela los programas y toma una instantánea
atómica de toda la memoria en uso; un programa de modo usuario la lee y la
escribe en una partición propia; el núcleo entra a S4. Al encender, el
cargador UEFI busca esa partición, valida la imagen, la pone en su lugar y
salta al núcleo restaurado, que sigue por el camino de despertar de S3.
Investigación: [I-024](../investigacion/externa/I-024.md). Es un mecanismo
de la base (reparte memoria y aparatos, [D-021](../decisiones/D-021.md));
la decisión de hibernar y la escritura en el disco son de modo usuario.

## Qué hace y qué promete

Se construye según [D-029](../decisiones/D-029.md), con principios de los
grandes y sin su código ([D-011](../decisiones/D-011.md),
[D-045](../decisiones/D-045.md)). Ninguna llamada es propia de Linux
([D-031](../decisiones/D-031.md)). Todo fallo se registra completo
([D-035](../decisiones/D-035.md)); los del cargador se muestran en pantalla.

### La partición y la imagen (`comun/src/hibernacion.rs`)
- Partición GPT de tipo `GUID_PARTICION` =
  `944A6696-5FF2-49A1-98E2-418D2834A387`. Ninguna otra partición se lee ni
  se escribe. Sin esa partición no hay hibernación: el cargador arranca
  normal y `HibernacionPreparar` con `capacidad` 0 da `NoEncontrado`.
- La imagen es un flujo de páginas de 4 KiB desde el primer byte de la
  partición: página 0 el `Encabezado`, después el índice (`EntradaIndice`
  `{pfn, suma}`, 256 por página, en orden estricto de `pfn`) y después una
  página de datos por entrada, en el mismo orden.
- Validez: `FIRMA_VALIDA` («NVKHIBER»), `VERSION`, tamaño del encabezado,
  CRC32 del encabezado (con su campo en cero) y del índice, cuentas
  coherentes, que quepa en la partición, y `suma_pagina` de cada página
  (mezcla de cada palabra de 64 bits con su posición: detecta palabras
  cambiadas, perdidas o movidas; no es criptográfica). Una imagen usada tiene `FIRMA_USADA` («NVKUSADA»).
- El encabezado lleva lo que el cargador compara con la máquina: ID de APIC
  de la CPU de arranque, RSDP, firma de hardware de la FACS, pantalla,
  huellas (de los tramos contiguos unidos) de las regiones de ACPI, de las de
  servicios de ejecución y de las reservadas del mapa de memoria, página del
  trampolín, tabla del sistema de UEFI (virtual), entrada, contexto y CR3.
- El buzón: una página del núcleo, dentro de la imagen, con
  `FIRMA_BUZON_NUCLEO`; el cargador la llena (`FIRMA_BUZON_CARGADOR`) con lo
  que hizo: servicios de ejecución listos o perdidos, páginas directas y por
  copia intermedia, funciones PCI sin bus maestro y tiempos del TSC.

### Llamadas (recurso con la parte `Hibernacion`, `TipoRecurso` 15)
- `HibernacionPreparar` (253): `PeticionHibernacion { capacidad, procesos,
  cantidad_procesos }` → `InfoHibernacion`. Hasta
  `MAX_PROCESOS_HIBERNACION` (32) manijas de procesos (`LEER`) que no se
  congelan: los manejadores que necesita quien escribe (AHCI, por ejemplo).
- `HibernacionLeer` (254): `(desplazamiento, *buf, largo)` → bytes copiados;
  0 al final. Anota hasta dónde se leyó.
- `HibernacionTerminar` (255): `CANCELAR` (0), `ENTRAR` (1), `APAGAR` (2).
  `ENTRAR` y `APAGAR` exigen la imagen leída entera al menos una vez
  (`EstadoIncorrecto` si no) y no vuelven si funcionan.

### Cómo debe usarla el programa que escribe (el servicio [hibernar](hibernar.md))
1. Buscar en los discos, solo leyendo, la tabla GPT y la partición de tipo
   `GUID_PARTICION`; `capacidad` = su tamaño en bytes. Si no hay, pasar 0 (o
   no llamar): la respuesta es `NoEncontrado` y no se congela nada.
2. `HibernacionPreparar` con su propio manejador de disco en `procesos`
   (y el proceso que lo hospede, si corre dentro de otro).
   Mientras vuelve, el núcleo avisa `SUSPENDIENDO` (5 s para la
   conformidad), congela y toma la instantánea. Errores: `Ocupado`,
   `FueraDeRango` (no cabe: antes de congelar con la estimación, o después
   con el tamaño real), `SinMemoria` (no hay memoria libre para la copia, o
   la memoria en uso creció más que el margen), `PlazoVencido` (un programa
   no dio su conformidad), `NoSoportado` (la máquina no puede: sin
   contextos de CPU, trampolín o registros de ACPI). En todos esos casos
   todo queda descongelado.
3. Si vuelve `TOMADA`: leer con `HibernacionLeer` y escribir en la partición
   las páginas 1 en adelante; vaciar la caché del disco; escribir la página
   0 (el encabezado) al final y vaciar otra vez.
4. `HibernacionTerminar(ENTRAR)`. Si el programa falla en cualquier paso
   después de `TOMADA`, debe llamar `HibernacionTerminar(CANCELAR)`: libera
   la imagen y descongela todo. Si ya escribió el encabezado y cancela,
   debe además borrar la firma de la página 0 (o escribir `FIRMA_USADA`): si
   no, el próximo arranque restauraría una imagen vieja sobre un sistema que
   siguió andando. Si el programa muere, o cierra la última manija del
   recurso con que la preparó, sin `HibernacionTerminar`, el núcleo la
   cancela solo y descongela todo (ver «Dueño de la imagen»).
5. Si `HibernacionPreparar` vuelve con `RESTAURADA`, la máquina se restauró:
   nada se escribe y todo ya está descongelado.

### Núcleo (`nucleo/src/energia/hibernacion.rs`)
- `anotar_arranque(&InfoArranque)` (desde `entrada_nucleo`, después de
  `efi::iniciar`): RSDP, tabla del sistema de UEFI, huellas del mapa,
  trampolín y pantalla del arranque actual.
- `preparar`: comprueba `capacidad`, `disponible()`, toma el turno de
  suspensión (`suspension::tomar_turno`: nadie suspende ni hiberna a la vez),
  pausa el respaldo de la memoria ([memoria](memoria.md)) y trae lo guardado de
  los procesos que siguen corriendo (los pedidos, el que llama y los que
  escuchan los eventos de energía; si no se puede, falla y no se hiberna),
  estima la imagen, comprueba memoria libre (en uso + 1/16 + 8192 páginas de
  margen, más 8192 que quedan libres), avisa y espera la conformidad,
  congela (`Hilo::suspender` de cada hilo de cada proceso que no es del
  núcleo, ni el que llama, ni los pedidos), reserva el depósito en bloques
  del asignador, reserva y llena el buzón, y corre
  `suspension::secuencia_instantanea`: la secuencia de S3 en modo S4
  (participantes, IOAPIC, reloj, solo lo que despierta de S4, sin alarma),
  pero en vez de dormir la CPU de arranque llama a `tomar_instantanea`, que
  copia cada página con estado `Nucleo`, `TablasPaginas`, `Monton`,
  `ObjetoMemoria`, `Fijada`, `Arranque` o `Retenida` que no sea del
  depósito. Después todo sigue como al despertar de S3 (sin `_WAK`). Con
  todo andando calcula las sumas, el CRC del índice y el encabezado.
- `entrar_s4`: despertadores de S4, `_PTS(4)` (si falla se registra y se
  sigue), demás CPU detenidas, solo lo que despierta de S4 habilitado,
  vectores de la FACS en cero (S4 arranca desde cero), caché vaciada y
  SLP_TYP de `\_S4` con SLP_EN. A los 3 s sin apagarse, S5; después
  `efi::apagar`; después pantalla de fallo. Sin `\_S4` en el firmware,
  `ENTRAR` apaga por S5 (la imagen igual está en el disco).
- Al restaurar: el cargador salta a `nuvarok_energia_reanudar_64` con el
  contexto de la CPU de arranque; la secuencia sigue por el camino de
  despertar de S3 (IOMMU de Intel, IOAPIC, reloj desde el RTC, IOMMU de AMD
  vuelta a encender con `iommu::reencender`, participantes, modo ACPI, secundarias con
  INIT-SIPI-SIPI) y `preparar` vuelve con `RESTAURADA` después de
  `despues_de_restaurar`: lee el buzón (sin servicios de ejecución si el
  cargador avisó que se perdieron: `efi::olvidar_servicios`), `_WAK(4)`,
  desarma despertadores, vuelve a quitar al firmware los controladores USB
  (`aparatos::quitar_controladores_del_firmware`, E-009), revisa los BAR y
  los buses de los puentes (`aparatos::revisar_tras_restaurar`), vuelve a
  aplicar la política de ASPM (`aspm::reaplicar`), libera el depósito y el
  buzón, devuelve la consola a la pantalla del firmware
  (`consola::cambiar_superficie(None)`, hasta que el video ponga otra),
  descongela y entrega `REANUDADO`. Los manejadores de modo usuario
  deben volver a iniciar sus aparatos al recibirlo: el firmware los
  reinició. Los de `disco`, `usb`, `red` y `sonido` lo hacen (suscritos con
  `biblioteca::energia`, [E-048](../errores/E-048.md)): comprueban que su
  aparato conserva lo que se le programó y, si no, lo vuelven a tomar; ver
  [disco](disco.md), [usb](usb.md), [red](red.md) y [sonido](sonido.md).
  Antes de congelar, `preparar` avisa `SUSPENDIENDO` a todo proceso suscrito
  y espera su conformidad (5 s), como en S3: los manejadores dejan su aparato
  quieto (el disco lleva a su medio lo escrito) antes de la instantánea.

### Dueño de la imagen (cancelación automática)
La imagen tomada tiene dueño: el proceso que llamó `HibernacionPreparar` y el
recurso (el objeto, no la manija) con que la pidió. `preparar` recibe ese
recurso desde la llamada y, al guardar la imagen, anota los dos números
(`DUENO_PROCESO`, `DUENO_RECURSO`).
- `tareas` avisa al finalizar cada proceso (`proceso_terminado(id)`, en
  `Proceso::finalizar`, después de cerrar sus manijas) y `objetos` al cerrarse
  la última manija de cada recurso (`recurso_cerrado(id)`, en
  `Recurso::al_cerrar_ultima_manija`). Los dos solo comparan con el dueño y,
  si es él, despiertan al hilo del núcleo «hibernacion»; no duermen ni toman
  candados que duerman.
- El hilo «hibernacion» (`hilo_vigia`) se crea la primera vez que se prepara
  una imagen (si no se puede crear, `preparar` falla antes de congelar
  nada). Al despertar (`revisar_dueno`), si hay imagen, no hay `ENTRAR` ni
  `APAGAR` en curso, y el proceso dueño terminó o el recurso quedó sin
  manijas, la cancela como `CANCELAR` (libera el depósito y el buzón,
  descongela y entrega `REANUDADO`) y escribe en el registro, como error, el
  nombre y el id del proceso, la imagen y el motivo.
- Al guardar la imagen se revisa una vez enseguida: si el dueño ya había
  cerrado el recurso desde otro hilo mientras se preparaba, se cancela.
- Una manija del mismo recurso en otro proceso (duplicada o transferida)
  mantiene vivo el recurso: entonces solo la muerte del proceso dueño cancela.
  Con el recurso raíz (que nunca queda sin manijas) también.
- Si `ENTRAR` o `APAGAR` vuelven con error, la imagen vuelve a quedar a cargo
  del hilo (se revisa enseguida).

### Cargador (`arranque/src/hibernacion.rs`)
`hibernacion::intentar` corre al principio de `arrancar`, después de la
pantalla y de comprobar la CPU y antes de leer el paquete de arranque.
1. Busca con `LocateHandleBuffer(ByProtocol, Block I/O)` los discos enteros
   (con medio, sin `LogicalPartition`, bloque de 512 a 4096). En cada uno lee
   la cabecera GPT del LBA 1 (firma «EFI PART», CRC32 de la cabecera y del
   arreglo de entradas) y busca entradas de tipo `GUID_PARTICION`. Lee la
   página 0 de cada una; usa la primera con `FIRMA_VALIDA`.
2. Valida el encabezado y la máquina: ID de APIC, RSDP, firma de hardware de
   la FACS (ACPI 6.5, 5.2.10: si cambió, no se restaura), pantalla, huellas
   de ACPI y reservadas, trampolín usable por debajo de 1 MiB. Lee el índice
   (CRC32, orden estricto) y comprueba que cada página de destino sea RAM
   usable hoy (convencional, del cargador, de servicios de arranque o ACPI
   recuperable) y que el buzón esté entre ellas.
3. Reserva cada tramo de destinos con `AllocatePages(AllocateAddress)`,
   partiendo en mitades; lo que no se puede (memoria del firmware o del
   cargador) queda pendiente. Reserva páginas que no son destino de nada
   (las que salen destino quedan reservadas y se pide otra vez) para las
   copias intermedias, los pares (origen, destino), las tablas propias en
   identidad de toda la RAM (páginas de 1 GiB si la CPU las tiene) y la
   rutina final con sus datos.
4. Lee los datos por un búfer de 4 MiB, comprueba la suma de cada página y la
   deja en su destino o en su copia intermedia.
5. Marca la imagen como usada (`invalidar`: lee, comprueba el identificador,
   escribe `FIRMA_USADA`, `FlushBlocks`, vuelve a leer y comprueba).
6. `ExitBootServices`; apaga el bus maestro de cada función PCI de tipo 0 que
   no sea puente, pantalla ni IOMMU (por ECAM de la MCFG; el firmware deja
   aparatos haciendo DMA, E-009); si el núcleo usaba servicios de ejecución
   y su huella coincide, `SetVirtualAddressMap` con el mismo mapa virtual
   (`ejecucion::fijar_mismo_mapa`) y compara la tabla del sistema con la del
   encabezado; llena el buzón; EFER.NXE, CR0.WP y el PAT como en el arranque
   normal; salta a la rutina final.
7. La rutina final carga sus tablas, copia los pendientes con `rep movsq`,
   agrega a su PML4 la mitad alta del núcleo restaurado (entradas 256 a 511
   del PML4 de la imagen), la vuelve a cargar y salta a la entrada con `rdi`
   = contexto y `rsi` = CR3.

Si algo no cuadra: sin partición o sin imagen, arranque normal. Imagen
inválida o máquina distinta (pasos 1 y 2): se marca usada y se arranca
normal. Fallo después de empezar a reservar (pasos 3 y 4): se marca usada,
se muestra el motivo y la máquina se reinicia en 10 s (`ResetSystem` en
frío). Si no se puede marcar usada: pantalla de fallo del cargador; ni se
restaura ni se arranca normal.

## Se toca libremente
- Mensajes en pantalla y en el registro.
- Los márgenes del depósito (`MARGEN_FIJO`, `MARGEN_DIVISOR`,
  `LIBRE_MINIMO`) y el tamaño del búfer de lectura del cargador.
- El orden de búsqueda de discos.

## No tocar sin revisar
- `comun/src/hibernacion.rs#Encabezado` (y `EntradaIndice`, `Buzon`, las
  huellas y `suma_pagina`): ver el motivo arriba. Cambiar cómo se calcula
  una huella hace que ninguna imagen anterior se restaure (se descarta y se
  arranca normal), lo que es seguro pero pierde lo que estaba en memoria.
- `tomar_instantanea`: ver el motivo arriba.
- La rutina final del cargador: ver el motivo arriba.
- `invalidar`: ver el motivo arriba.

## Dónde tener más cuidado
- La imagen lleva las cuentas de las ranuras del respaldo y no su contenido,
  que está donde lo puso su programa. La pausa dura mientras exista la imagen:
  desde antes de tomarla hasta que se cancela o se restaura ninguna ranura
  cambia. Quien hiberne no debe dejar que otro sistema escriba ese lugar.
- En un disco sin partición de hibernación el cargador solo lee
  la GPT y no escribe nada. La única escritura posible es `invalidar`, sobre
  una partición de tipo `GUID_PARTICION` con imagen válida.
- La lista de estados que se copian debe cubrir toda página que el núcleo
  restaurado vaya a leer. Un estado nuevo del asignador físico que guarde
  datos entra en `guarda_estado`; uno que no (libres, cachés por CPU,
  emergencia) no. Las listas del asignador viven en los descriptores, no en
  las páginas libres.
- El depósito no se copia: el núcleo restaurado lo libera con la lista de
  bloques que quedó en su montón (que sí está en la imagen).
- Pantalla: el núcleo escribe en el framebuffer del arranque anterior; por
  eso la pantalla debe ser igual y su tramo se descuenta de la huella
  reservada.
- Servicios de ejecución de UEFI: valen solo si `SetVirtualAddressMap`
  acepta el mismo mapa; si no, el núcleo deja de llamarlos y el apagado y
  reinicio de respaldo se pierden hasta el próximo arranque normal.
- La IOMMU de AMD se vuelve a encender solo al restaurar; tras una suspensión a
  RAM (S3) sigue sin hacerse ([iommu](iommu.md)). La de Intel se apaga antes de
  entrar a S4.
- Cancelación automática: la hacen `revisar_dueno` y su hilo. Toda vía nueva
  por la que un proceso deje de existir sin pasar por `Proceso::finalizar`, o
  todo tipo de recurso que no avise al cerrarse, deja una imagen sin dueño y
  los procesos congelados.
- Los manejadores de modo usuario reciben `REANUDADO` pero no saben si fue
  S3, S4 o la cancelación de una suspensión o de una hibernación (donde el
  aparato no se reinició); tras S4 el firmware reinició todos los aparatos.
  Por eso comprueban antes de volver a tomar su aparato. Los procesos
  `NO_CONGELAR` (el que corre el servicio de disco, que es el `anfitrion` si
  el disco comparte grupo de aislamiento) siguen vivos durante la escritura de
  la imagen y reciben los mismos avisos.
- La firma de hardware de la FACS cambia cuando cambia el hardware o la
  configuración del firmware: en ese caso no se restaura (ACPI lo exige).

## Pruebas
`inicio`, sección «energía: enlaces PCIe (ASPM) e hibernación (sin
hibernar)» (`usuario/inicio/src/pruebas/hibernacion.rs`), nunca pide
`ENTRAR` ni `APAGAR` y nada se escribe en ningún disco:
- Rechazos: leer y cancelar sin imagen (`EstadoIncorrecto`), modo 9
  (`ArgumentoInvalido`), capacidad 0 (`NoEncontrado`), partición de 1 MiB
  (`FueraDeRango`) y un recurso sin la parte `Hibernacion` (`SinDerechos`).
- Cancelación automática por recurso: `inicio` prepara con un recurso
  propio y cierra su única manija; el núcleo debe cancelar en menos de 3 s
  (`HibernacionLeer` con otro recurso da `EstadoIncorrecto`) y el hijo en
  bucle volver a correr.
- Cancelación automática por proceso: un hijo de código de máquina
  (`programas::preparar_hibernacion`) recibe un recurso y la manija del
  proceso de `inicio` (que no se congela), prepara y sale sin terminar; debe
  haber recibido `TOMADA`, el núcleo debe cancelar en menos de 3 s y el hijo
  en bucle volver a correr. En ambas, si el núcleo no cancela, la prueba
  cancela ella misma y lo da por falla.
- Instantánea: un hijo en bucle; `HibernacionPreparar` con capacidad
  enorme; el hijo debe quedar suspendido; se lee el encabezado y se valida
  con `comun::hibernacion`, coincide con `InfoHibernacion`; se lee el índice
  entero (CRC32 y orden) y la primera y la última página de datos (sumas);
  leer en el final da 0; `CANCELAR`; el hijo vuelve a correr y leer da
  `EstadoIncorrecto`.

Por probar en la máquina real cuando haya una partición de hibernación (el
programa que escribe es [hibernar](hibernar.md)): una hibernación completa
con S4 y una restauración, con el botón de encendido
y con el firmware cambiado entre medio (no debe restaurarse).

Fecha de esta declaración: 2026-12-20.
