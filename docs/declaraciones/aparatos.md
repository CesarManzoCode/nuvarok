---
id: aparatos
tipo: declaracion
capa: base
codigo: nucleo/src/aparatos/, nucleo/src/llamadas/aparatos.rs y nucleo/src/llamadas/acpi.rs
depende_de: [nucleo, comun, acpi, cpu, ioapic, iommu, memoria, objetos, tareas, reloj, sinc, registro, consola, energia, llamadas, nucleo-ancla]
decisiones: [D-011, D-021, D-029, D-030, D-031, D-035, D-045, D-061]
errores: [E-003, E-009, E-023, E-437]
zonas_protegidas:
  - ruta: nucleo/src/aparatos/ecam.rs#mapear_bus
    huella: ""
    motivo: "La dirección de configuración usa el bus absoluto: `base + (bus << 20) + (dispositivo << 15) + (función << 12) + registro`; la base de la MCFG es la del bus 0 del segmento, no la del primer bus del rango (E-003)."
  - ruta: nucleo/src/aparatos/interrupcion.rs#liberar
    huella: ""
    motivo: "Una ranura se libera quitando su receptor y esperando a que `en_curso` llegue a cero: la última referencia al receptor nunca se suelta dentro de la interrupción. El orden de candados de la cabecera del archivo evita el abrazo mortal con la interrupción."
  - ruta: nucleo/src/aparatos/interrupcion.rs#confirmada
    huella: ""
    motivo: "Una línea compartida con aparatos ACPI se cierra al llegar y se abre cuando confirmaron todos sus miembros por nivel; quien se va sin confirmar resta su parte. Abrirla antes repite la interrupción sin fin; no restarla la deja cerrada para siempre. Las líneas solo de PCI y las exclusivas no pasan por la cuenta."
  - ruta: nucleo/src/aparatos/acpi/mod.rs#soltar
    huella: ""
    motivo: "Cerrar la última manija no evalúa AML ni duerme: lo que lo necesita (`_REG`, `_DSW`) va al hilo «aparatos-acpi», y la entrega se borra al final para que el dueño siguiente no se cruce con el anterior."
  - ruta: nucleo/src/aparatos/aparato.rs#soltar
    huella: ""
    motivo: "Al soltar un aparato: bus maestro apagado, interrupciones revocadas, entrada de la IOMMU devuelta y recién después se suelta el dominio. Cambiar el orden deja una ventana en la que el aparato hace DMA a páginas que ya no son suyas."
  - ruta: nucleo/src/aparatos/caliente.rs#revisar
    huella: ""
    motivo: "Una vuelta del hilo «aparatos», con la topología tomada: notificaciones, ranuras, funciones (puentes antes que lo de abajo) y recién después lo nuevo. Los registros de ranura solo se escriben si el firmware cedió su control por `_OSC`; lo que repartió el firmware no se mueve; nunca se espera a un programa con la topología tomada; un aviso nunca sale con un candado giratorio tomado. Romper cualquiera de estas congela la máquina o le quita la ranura al firmware."
  - ruta: nucleo/src/aparatos/aparato.rs#desligar
    huella: ""
    motivo: "Una función sale del registro marcándola ida con su estado tomado, antes de revocar y de bloquear su entrada en la IOMMU, y nunca se libera: una manija vieja da errores en vez de tocar al aparato que ocupó su dirección."
  - ruta: nucleo/src/aparatos/aparato.rs#bits_del_nucleo
    huella: ""
    motivo: "Lo que el dueño de un aparato no puede escribir en su configuración: decodificación, bus maestro e INTx del comando, BAR y ROM, MSI y MSI-X, inicio de FLR, ACS, ATS, PRI, PASID, SR-IOV, BAR redimensionables, el tamaño de lectura cuando el camino carga más de lo que ella admite y los registros de AER (estados, máscaras, severidad y, en un puerto raíz, comando, estado y origen de errores de raíz). Abrir cualquiera de estos deja al aparato saltarse la IOMMU, tomar interrupciones ajenas o esconder sus errores al núcleo."
  - ruta: nucleo/src/aparatos/errores_pcie.rs#preparar_hardware
    huella: ""
    motivo: "Orden al preparar un puerto raíz: comando de raíz en 0, SERR por mensajes apagado, estados limpios e informe habilitado debajo, MSI o MSI-X programado (por la tabla de remapeo propia si hay IOMMU) y recién al final el comando de raíz. Habilitarlo antes del mensaje deja una interrupción sin destino; dejar SERR encendido hace que el firmware o un NMI atiendan lo mismo."
  - ruta: nucleo/src/aparatos/errores_pcie.rs#recuperar
    huella: ""
    motivo: "Recuperación de un error fatal: marcar `reiniciando` y revocar interrupciones y bus maestro de todo lo de debajo antes del reinicio del bus secundario; después de que vuelve cada función, su configuración guardada y decodificación de lo entregado sin bus maestro, limpiar los errores que deja el propio reinicio y recién entonces desmarcar y avisar. Se hace con la topología tomada, y no se reinicia un enlace que cortó DPC o cuya ranura está vacía: eso lo atiende `caliente`. Cambiar el orden deja DMA o interrupciones sueltas durante el reinicio, o un aviso de error falso por la caída del enlace."
---

# aparatos

PCI Express, IOMMU AMD-Vi, interrupciones, DMA, puertos de E/S, pantalla del
firmware y acceso a ACPI, para que los manejadores de aparatos vivan en modo
usuario. Investigación de base:
[I-012](../investigacion/externa/I-012.md). Conexión en caliente:
[I-058](../investigacion/externa/I-058.md).

## Qué hace y qué promete

La base no maneja aparatos: los reparte
([D-029](../decisiones/D-029.md), [D-021](../decisiones/D-021.md)). Nada de
esta pieza es propio de Linux ([D-031](../decisiones/D-031.md)); se escribe
con principios de los grandes y sin su código
([D-011](../decisiones/D-011.md), [D-045](../decisiones/D-045.md)). Todo fallo
del hardware se registra completo y el arranque sigue con lo que haya
([D-035](../decisiones/D-035.md)).

### Orden de uso
1. Antes: `acpi::iniciar`, el intérprete AML con `\_PIC(1)`, la memoria, la
   IDT y el APIC, `cpu::ioapic::iniciar`, el reloj, `tareas::iniciar` y las
   CPU secundarias en línea.
2. `aparatos::iniciar() -> Result<(), Error>` en la CPU de arranque, antes del
   primer programa. No duerme. Solo falla si ya se había iniciado; lo demás
   se registra y se sigue: sin MCFG no hay aparatos PCI; sin IVRS ni DMAR, los
   aparatos hacen DMA sin aislamiento (se avisa).
3. Hace, en este orden: mapa ECAM por bus, enumeración recursiva (puentes
   sin número reciben un bus libre de la ventana de su padre; BAR del
   firmware se respetan y solo se asignan los que faltan, dentro de las
   ventanas del puente), INTx apagado en todo lo que no es puente, rutas de
   INTx por `_PRT` (con giro por puente) y sobrescrituras de la MADT, marca de
   lo que es del sistema (puentes, ISA, IOMMU), controladores USB quitados al
   firmware y detenidos (ver «Controladores del firmware»), copia del ASPM
   que dejó el firmware en cada enlace (`aspm::iniciar`, declaración
   [aspm](aspm.md)), ACS de aislamiento, lectura
   de la IVRS o la DMAR e identificador de cada función, grupos de aislamiento, registro
   fijo de funciones, IOMMU encendida, vectores de interrupción para
   programas, puertos del núcleo y una línea en el registro por función
   (dirección, identificadores, clase legible, BAR, INTx y su GSI, MSI y
   MSI-X, grupo, IOMMU).
4. Después del registro guarda la configuración de cada función y arranca el
   hilo del núcleo «aparatos» (`caliente::iniciar`). El hilo espera a que
   `errores_pcie::iniciar` pida su parte de `_OSC` (`control_listo`), pide el
   control de las ranuras (solo si hay alguna con conexión en caliente) y
   reparte los BAR que el arranque dejó sin asignar. Si falla, se registra y
   se sigue sin ver lo que aparezca o se vaya.

### Controladores del firmware (E-009)
`aparatos/firmware.rs#quitar_controladores`, antes de encender la IOMMU: cada
controlador USB que no es del sistema (xHCI, EHCI, OHCI, UHCI) se le quita al
firmware por su traspaso (semáforo del sistema operativo; si el firmware no
lo suelta en 1 s, a la fuerza), se le apagan las SMI, se detiene (xHCI y EHCI
sin Run/Stop ni interrupciones, OHCI en reinicio, UHCI parado) y se le apaga
el bus maestro. Una línea en el registro por controlador: traspaso, si
corría y si se detuvo (en rojo si no se detuvo en el plazo).
`aparatos::quitar_controladores_del_firmware()` repite lo mismo después de
restaurar una imagen de hibernación (el firmware de ese arranque volvió a
tomarlos; declaración [hibernacion](hibernacion.md)).

### Después de restaurar una imagen de hibernación
- `aparatos::revisar_tras_restaurar() -> (bar, puentes)`: primero
  `caliente::reponer_tardias` (buses, ventanas y BAR que repartió el núcleo y
  el firmware no conoce); después, cada función del
  registro debe seguir respondiendo (si no, error en el registro); los
  puentes deben tener los mismos buses (si no, error: no se renumera); cada BAR
  que el firmware de ese arranque dejó en otra dirección vuelve a la del
  registro. Después de los BAR vuelve a encender la decodificación de
  memoria y de puertos que corresponde a los BAR asignados
  (`Funcion::decodificacion_necesaria`; son bits del núcleo en el registro de
  comando, que un programa no puede escribir): sin ella el manejador lee todo
  unos en su BAR aunque la dirección sea la de siempre. El bus maestro no lo
  enciende el núcleo: lo pide de nuevo cada manejador al reanudar
  ([E-048](../errores/E-048.md)). Devuelve cuántos BAR reescribió y cuántos
  puentes no coinciden.
- La IOMMU vuelve a encenderse (declaración [iommu](iommu.md)).

### PCI
- Dirección ECAM: ver «Dónde tener más cuidado».
- `aparatos::funciones()` (iterador, sin las idas), `funcion(indice)` (también
  las idas), `buscar(Direccion)`, `funcion_por_id(segmento, id)`,
  `grupo(numero)`: sin candados, sirven en una interrupción.
  `info(posicion) -> InfoAparato`: `posicion` es el lugar en `funciones()`, no
  el índice. `f.bars()` y `f.buses_puente()` dan una copia de ahora.
- `InfoAparato.padre`: dirección empacada del puente del que cuelga la
  función, o `SIN_PADRE` si está en un bus raíz. `InfoAparato.retirado`: 1 si
  la función dejó de responder (ver «Conexión en caliente»).
- **Registro** (`registro.rs`): lista que solo crece (hasta 65536 entradas).
  Una función publicada no se mueve ni se libera, y su índice es suyo. Si
  otro aparato ocupa su lugar queda **ida**: no aparece en `funciones` ni en
  `buscar`, lee todo unos y sus escrituras se descartan. Si la misma tarjeta
  vuelve al mismo lugar y nadie usa la entrada, se aprovecha.

### IOMMU
Declaración [iommu](iommu.md): AMD-Vi e Intel VT-d detrás de una interfaz común.

### Grupos de aislamiento
Las funciones de un grupo pueden hacer DMA entre sí sin pasar por la IOMMU
(puentes sin ACS completo, multifunción sin ACS, alias de DeviceID). Solo se
entregan todas al mismo proceso. `InfoAparato.grupo` lo muestra. Un control
ACS que la función no admite en su capacidad cuenta como habilitado (la
especificación PCIe lo exige a quien hace ese tráfico entre pares); sin
capacidad ACS no cuenta nada (E-010).

### Conexión en caliente (`caliente.rs`, `ranuras.rs`, `reparto.rs`, `enumeracion.rs`)
El núcleo sabe qué apareció o se fue y lo deja listo para entregar; la
política (nombres, qué manejador) vive en modo usuario
([administrador](administrador.md)). Escrito el 2026-12-25, sin compilar ni
probar.
- **Cuándo se revisa.** Hilo «aparatos»: cada 1 s si hay ranuras PCIe con
  conexión en caliente (y con la interrupción del puerto, que comparte el
  vector 0xF5), ante notificaciones ACPI, al despertar de S3 y a pedido
  (`pedir_revision()`). Sin ranuras no sondea.
- **Ranuras nativas.** Puertos raíz o de bajada con ranura y conexión en
  caliente. Con el control cedido por `_OSC`: eventos limpios, avisos por
  interrupción, energía, indicadores, interbloqueo, seguro (MRL) y DPC para
  errores fatales. Cada comando espera su confirmación (1 s como mucho; si no
  llega se avisa y no se vuelve a esperar). Sin control solo se observan.
- **Ranuras de ACPI.** Objetos con `_EJ0` que cuelgan de un puente raíz y no van
  en una ranura nativa del núcleo: `_STA`, `_EJ0`, `_OST`, `_SUN`. ExpressCard
  y los túneles PCIe de Thunderbolt entran por su puente, como cualquiera.
- **Lo que llega.** Espera a que responda (5 s como mucho), recorre también los
  puentes nuevos, les da números de bus (hasta 8 por ranura, ensanchando los
  puentes de arriba sin renumerar), ventanas y BAR, reloj común, MPS, MRRS,
  LTR, ACS, INTx por `_PRT`, unidad y DeviceID de IOMMU, grupo, AER y la
  última política de ASPM. Entra al registro y se avisa `NUEVO`, cada
  puente antes de lo que cuelga de él.
- **Reparto.** Nada del firmware se mueve. Un BAR busca hueco en la ventana de
  su puente; si no hay, la ventana crece por un extremo o, vacía, se busca
  entera más arriba, hasta el `_CRS` del puente del anfitrión menos lo que
  usan otros. Un puente nuevo con ranura vacía recibe 2 MiB de reserva por
  clase. Lo que no cabe queda sin asignar, se dice y se reintenta al soltarse
  algo. También los BAR que el firmware dejó sin dirección.
- **Lo que se va.** Retirada: señal y `RETIRADO`; `AparatoObtener` da
  `NoEncontrado`. Vuelve la misma (identificadores, revisión, clase,
  subsistema y número de serie): se le repone su configuración, sin bus
  maestro y con sus interrupciones revocadas, y avisa `REGRESO`. Otra en su
  lugar: la vieja sale (`RETIRADO` con detalle 1) y la nueva es `NUEVO`.
- **Expulsión.** Por botón (5 s para arrepentirse), firmware o
  `AparatoRanura`: `senales::EXPULSION` y `PEDIDO_EXPULSION` a los dueños, no
  se entrega nada más de la ranura, y se espera a que suelten (30 s; por
  llamada, su plazo, 60 s como mucho). Si no sueltan se cancela
  (`EXPULSION_CANCELADA`, `Ocupado`), salvo `RANURA_FORZAR`. Después se corta
  la energía y, al expulsar, se suelta el interbloqueo o se ejecuta `_EJ0`.
- **S3 e hibernación.** Al despertar se repone lo que repartió el núcleo
  (el firmware no lo conoce), se vuelve a pedir `_OSC`, se reprograman las
  ranuras y se revisa si la tarjeta es la misma.
- **`AparatoRanura`** (285): `operacion_ranura::*`; devuelve `InfoRanura`.
- **`AparatoBarTamano`** (286, `redimension.rs`): consulta o cambia un BAR
  redimensionable de una función que nadie tiene. Si no cabe donde está,
  reparte de nuevo solo la rama de puentes que nadie usa; si tampoco, todo
  vuelve a como estaba (`SinRecursos`). No mueve la pantalla del firmware.
- **`AparatoVirtuales`** (287, `virtuales.rs`): crea o quita funciones virtuales
  de SR-IOV; cada una llega como `NUEVO`, con su DeviceID, grupo, BAR y MSI-X,
  y se entrega como cualquiera. Quitarlas con alguna en uso: `Ocupado`. Un
  reinicio de la física las deshace.

### Avisos (`presencia.rs`)
- **Avisos** (`AparatoEventos(recurso, puerto, clave)`, recurso `Aparatos`,
  puerto con `ESCRIBIR`; devuelve la generación actual): hasta 64
  suscripciones; las de puertos cerrados se quitan al suscribir otra o al
  fallar la entrega. Cada aviso suma 1 a la generación (bajo el candado de
  las suscripciones, así todas ven el mismo orden) y encola en cada puerto
  un paquete `paquete::APARATO` (9): `datos[0]` = evento | dirección << 32,
  `datos[1]` = generación, `datos[2]` = fabricante | aparato << 16 |
  detalle << 32, `datos[3]` = proceso (en `ENTREGADO`). Se encola con
  `encolar_usuario` (crece); un salto de generación dice que se perdió algo
  (E-023).
- **Eventos** (`comun::llamadas::evento_aparato`): `RETIRADO` 1 (detalle 1:
  además salió del registro), `REGRESO` 2, `ENTREGADO` 3 (por
  `AparatoObtener`), `SOLTADO` 4 (al cerrar la última manija), `RANURA` 5
  (detalle: `estado_ranura`, bits 0 a 2), `DESCONOCIDO` 6 (responde y no se
  pudo registrar; el registro del núcleo dice por qué),
  `DESCONOCIDO_RETIRADO` 7, `ERROR_CORREGIBLE` 8, `ERROR_NO_CORREGIBLE` 9,
  `RECUPERACION` 10, `NUEVO` 11, `PEDIDO_EXPULSION` 12 (`datos[3]` = dueño),
  `EXPULSION_CANCELADA` 13.

### Errores de PCIe (`aparatos/errores_pcie.rs`, AER)
Investigación: [I-023](../investigacion/externa/I-023.md).
- `iniciar()` (desde `arranque_final`, después del intérprete AML): pide a
  cada puente raíz por `_OSC` (`acpi::aml::osc_pcie`) el control de AER y de
  la capacidad PCIe, con consulta primero (las ranuras las pide después
  `caliente`, sumadas a lo concedido). Un puerto
  raíz se atiende solo si su puente concedió, tiene capacidad AER y la HEST
  no lo marca como «primero el firmware». Sin eso no se toca nada y
  `ErroresAer` solo lee.
- Por puerto atendido (`preparar_hardware`, también al despertar de S3):
  comando de raíz en 0; SERR por mensajes apagado en el control de raíz;
  en el puerto y todo lo de debajo, informe de errores encendido en el
  control de aparato, aviso no fatal tapado en la máscara de corregibles y
  estados limpios; MSI (preferido) o MSI-X al vector `VECTOR_ERRORES_PCIE`
  (0xF5) de la CPU de arranque, por una tabla de remapeo propia si la IOMMU
  remapea (si el puerto comparte solicitante, sin interrupción); estado de
  raíz limpio y comando de raíz con los 3 bits. Las demás máscaras y la
  severidad quedan como las dejó el firmware. Sin MSI ni MSI-X, sondeo.
- Hilo «errores-pcie»: lo despierta la interrupción (que solo marca y
  despierta) y revisa cada 5 s (cada 1 s si algún puerto va por sondeo). Por
  puerto: estado de raíz e identificador de origen; en el puerto y cada
  función de debajo que no se esté reiniciando, lee y limpia estado de
  aparato, corregibles y no corregibles (con severidad, primer error y
  encabezado del TLP). Sin AER, solo la clase por el estado de aparato
  (detalle con el bit 31). Cada error va completo al registro, con nombres
  de los bits, y se avisa con `paquete::APARATO`:
  `evento_aparato::ERROR_CORREGIBLE` (8; detalle = bits) y
  `ERROR_NO_CORREGIBLE` (9; detalle = bits; `datos[3]` = proceso dueño |
  1 << 63 si es fatal) a los suscritos de `AparatoEventos` y al dueño
  suscrito con `AparatoErrores`. Más de 100 corregibles por segundo de una
  función: se tapan esos bits en su máscara y se registra.
- Un fatal reinicia el enlace (`recuperar`): el puente de arriba (o el
  propio puerto si el error es de él) hace reinicio del bus secundario
  (2 ms, 100 ms de espera, hasta 1 s para que vuelva cada función con sus
  mismos identificadores). Antes: lo de debajo queda `reiniciando`, con
  interrupciones revocadas y bus maestro apagado. Después: configuración
  guardada (`Funcion::reponer_config`), decodificación de lo
  entregado sin bus maestro, informe de errores otra vez, errores del propio
  reinicio limpiados. Cada función avisa `RECUPERACION` (10; detalle 1
  volvió, 0 se perdió); si alguna se perdió, `caliente::pedir_revision`. Un
  enlace cortado por DPC o de una ranura vacía no se reinicia.
  El dueño vuelve a encender su bus maestro con `AparatoBusMaestro`.
- `AparatoErrores` (251): el dueño suscribe un puerto a los errores de su
  aparato; `datos[1]` es una secuencia propia desde 1; la suscripción
  termina con la entrega. Hasta 64.
- `estado(direccion) -> EstadoAer` (`ErroresAer`, 250, en la pieza
  [errores](errores.md)): registros actuales (solo lectura), si lo atiende
  el núcleo, modo de interrupción y cuentas de la función. `totales()` suma
  para `ErroresContadores`.

### Objetos
- `Aparato` (`TipoObjeto::Aparato`): uno por función entregada; exclusivo.
  Derechos por defecto: duplicar, transferir, leer, escribir, mapear, leer
  propiedades, administrar.
- `DominioDma` (`aparatos::dma::DominioDma`) y `FijacionDma`
  (`TipoObjeto::Fijacion`): `DominioFijar` fija memoria y devuelve
  direcciones de bus (sin IOMMU, las físicas; contiguas solo si la memoria
  ya lo es). Cerrar la fijación la desmapea; la memoria se suelta cuando la
  IOMMU confirmó.
- `InterrupcionUsuario` (`TipoObjeto::Interrupcion`): MSI, MSI-X, INTx
  (línea compartida), GSI de la plataforma (exclusiva) o de un aparato ACPI,
  GPE de ACPI o pin GPIO.
  Cada disparo anota el instante y activa `LEGIBLE`, o encola un paquete
  `INTERRUPCION` si está vinculada a un puerto. Lo que es por nivel queda
  cerrado en su origen hasta `InterrupcionConfirmar`. Revocada: `PAR_CERRADO`.
- El `Aparato` activa `senales::RETIRADO` mientras su función está retirada y
  `senales::EXPULSION` desde que se pide expulsarla hasta que se cancela. Con
  la función retirada sus llamadas dan `NoEncontrado`.

### Entrega y devolución de un aparato
- `AparatoObtener` niega lo del sistema (`SinDerechos`), un grupo de otro
  proceso, una función ya entregada o con memoria de BAR todavía viva
  (`Ocupado`). Si ya estuvo entregada se reinicia antes (FLR, D3→D0 o
  reinicio del bus secundario si todo lo de ese bus está libre o es del
  mismo proceso; si no hay forma, se avisa y se entrega igual). Queda con
  decodificación encendida, sin bus maestro y sin INTx.
- Entregar avisa `ENTREGADO` con el proceso; soltar avisa `SOLTADO`. Una
  función retirada da `NoEncontrado`.
- El bus maestro solo se enciende con `AparatoBusMaestro` y, si la IOMMU
  cubre al aparato, después de `AparatoDominioDma`.
- Al cerrar la última manija (sin dormir): bus maestro apagado,
  interrupciones revocadas, entrada de la IOMMU al estado de arranque (o al
  dominio de su alias entregado), puertos quitados.
- `_RST` de ACPI (`AcpiAparatoEvaluar`) sobre el aparato que describe una
  función PCI: el núcleo guarda su configuración antes y la repone después;
  con otro dueño de la función, `Ocupado`. Es el reinicio de los módems PCIe
  que no vuelven con FLR (ficha I-106).
- `AparatoReinicioPropio` (298): lo mismo para el aparato que se reinicia con
  sus propios registros y pierde sus BAR (el modo 1 de las tarjetas AMD, ficha
  I-123). El dueño llama antes y después; se guarda y se repone el dispositivo
  entero, también las funciones que no son suyas (el sonido de la gráfica), con
  su MSI. Las interrupciones y el bus maestro del dueño se piden de nuevo; sus
  BAR mapeados siguen valiendo. Si se va a medias, se repone antes de entregarlo
  otra vez. (2026-12-27, sin compilar ni probar.)
- `AparatoConfigEscribir` conserva los bits del núcleo (ver zona protegida)
  y deja el resto; con `CONFIGURACION` levantada
  ([nucleo-ancla](nucleo-ancla.md)) escribe todo. Pasar de D3 a D0 con reinicio suave revoca sus
  interrupciones y restaura su configuración.
- `AparatoBar`: un BAR de memoria es memoria física (combinación de
  escrituras si es precargable, sin caché si no); uno menor que una página
  solo si nadie más tiene registros en esa página. Un BAR de E/S habilita
  sus puertos al proceso que lo pide.

### Aparatos que solo describe ACPI (`aparatos/acpi/`)
Formatos: `comun::aparatos_acpi` y `comun::recursos_acpi`. Investigación:
[I-063](../investigacion/externa/I-063.md).
- `AcpiAparatoInfo` lista cada `Device` con `_HID`, `_CID`, `_UID`, `_STA`,
  `_ADR`, padre, función PCI y qué métodos tiene. `AcpiAparatoAbrir` lo
  entrega a un solo dueño (`Ocupado` si ya lo tiene o si lo atiende el
  núcleo: el controlador embebido y los generadores de eventos).
- `AcpiAparatoEvaluar`: un nombre relativo (sin `\` ni `^`: `SinDerechos`), con
  plazo (10 s; máximo 60) y resultado de hasta 1 MiB. `_DEP`, `_DSD`, `_DSM`,
  `_PRS` y WMI (`_WDG`, `WMxx`, `WQxx`, `_WED`) se piden así.
- `AcpiAparatoRecurso`: solo lo que declara su `_CRS`. La memoria va en
  páginas enteras, sin caché, y se niega si toca el APIC, un IOAPIC, el HPET,
  la ECAM, una IOMMU, un BAR, RAM administrada o el mismo registro de otro
  aparato entregado. Los puertos, como en `PuertosEs`. Las líneas compartidas
  se suman a las demás de su GSI.
- `AcpiAparatoOperar`: energía D0 a D3 frío (`acpi/energia.rs`: `_PRx`,
  `_PSx` y recursos de energía con cuenta de usos; no se apaga uno que
  nombra un aparato sin dueño), `_SRS`, `_DIS`, `Notify` a un puerto y
  despertar por `_PRW` o, en el reposo activo, por sus interrupciones; y decir
  si tiene un método y cuántos argumentos toma, sin evaluarlo (`EXISTE`).
- Despertar por un puente (`despertar.rs`): el dueño de una función PCI lo pide pasando PME_En
  de 0 a 1 en su PMCSR; el que dejó puesto el firmware no cuenta, y por eso quien lo encuentre
  en 1 lo baja antes. Al dormir (S3, S4 y reposo activo) el núcleo sube por los puentes, y al
  final por el del anfitrión, hasta el primero con `_PRW`, lo arma y lo desarma al volver. Si la
  función trae su propio `_PRW` no hace nada: lo arma su dueño. Sin ningún `_PRW`, lo avisa.
  (2026-12-28, escrito, sin compilar ni probar.)
- `AparatoDominioDma` acepta también un aparato ACPI: con una tabla de la
  IOMMU que lo nombre, su dominio es traducido y al soltarlo queda bloqueado; sin
  ella es directo (bus = físico) y, si hay IOMMU, se avisa. Dos aparatos con el
  mismo identificador, o uno con el de una función PCI, dan `Ocupado`. **Cuidado**:
  a un aparato ACPI no se le puede cortar el bus desde el núcleo; con dominio
  directo, su controlador tiene que detenerlo antes de soltar la memoria, y si el
  proceso muere sin hacerlo el aparato puede escribir en memoria ajena.
- `AcpiEspacioAtender` da un canal por el que llegan los accesos del AML
  (`PedidoEspacio` → `RespuestaEspacio`, 3 s). Cerrarlo deja de atender.
- Pines (`acpi/gpio.rs`): el controlador se registra con sus pines y un
  puerto; quien toma un `GpioInt` recibe una `InterrupcionUsuario` y el
  controlador, los cambios por hacer (armar, desarmar, abrir). Los de `_AEI`
  los atiende el núcleo con `_Exx`, `_Lxx` o `_EVT`.

Lo que falta: los recursos con conexión (`GpioIo`, I2C, SPI, UART, DMA fija)
no se entregan: se leen de la plantilla y los da el controlador de su bus;
despertar por un bloque GPE propio devuelve `NoSoportado`; una línea que
sale de otro aparato (`ResourceSource`) se toma como GSI. Nada se ha probado
en una máquina.

### Puertos de E/S
`PuertosEs` niega los del núcleo (bloques ACPI de la FADT, SMI, registro de
reinicio, PIC, PIT, RTC, COM1, 0xCF8–0xCFF) y los de un BAR de E/S (van por
`AparatoBar`). Con `PUERTOS` levantada los del núcleo se permiten; los de un
BAR siguen igual. Un rango es de un solo proceso a la vez.

### Pantalla
`PantallaObtener` entrega el framebuffer del firmware como memoria física
con combinación de escrituras; desde entonces la consola deja de dibujar.
Mientras el objeto de memoria vive, cada pedido da otra manija del mismo;
cuando desaparece (sin manijas ni mapeos) la consola recupera la pantalla
(E-014).

`PantallaCambiar` (recurso `Pantalla`) lo usa el manejador de video para
decirle al núcleo cuál es la imagen a la vista: una memoria física (o
rebanada), un desplazamiento y un `InfoPantalla`. El núcleo comprueba formato,
medidas y que el tramo esté entero dentro de un BAR de un aparato de pantalla,
mapea ese BAR una sola vez con combinación de escrituras y pasa la consola a
esa superficie; con memoria 0 vuelve a la del firmware. Así la pantalla de
fallos se ve aunque el modo haya cambiado (D-035). El núcleo no toca registros
de pantalla: un cursor, un plano o una salida apagada siguen como estén
([I-048](../investigacion/propia/I-048.md)).

### ACPI
`AcpiTabla` copia una tabla (incluida la DSDT); `AcpiEvaluar` evalúa un
objeto del espacio de nombres con argumentos y resultado serializados
(`comun::llamadas::valor_acpi`).

### Recursos que exige cada llamada
`Aparatos`: `AparatoEnumerar`, `AparatoObtener`, `AparatoEventos`,
`AparatoRanura`, `AparatoBarTamano`, `AparatoVirtuales`. `Interrupciones`:
`InterrupcionPlataforma`. `PuertosEs`, `Pantalla`, `Acpi`: las suyas. Las
demás obran sobre objetos que solo se consiguen con esos recursos y piden los
derechos de la manija.

### Lo que pide a otras piezas
- `consola::pantalla_firmware() -> Option<comun::arranque::Pantalla>`,
  `consola::ceder_pantalla()`, `consola::recuperar_pantalla()`,
  `consola::cambiar_superficie` y `consola::cabe_texto`;
  `ObjetoMemoria::rango_fisico`;
  `ObjetoMemoria::al_desaparecer`.
- `energia::reclamar_gpe`, `rearmar_gpe`, `soltar_gpe` para los GPE.
- `cpu::idt::{reservar_vector, registrar}`, `cpu::ioapic::{enrutar,
  enmascarar, desenmascarar}`, `memoria::ObjetoMemoria::nueva_fisica`,
  `tareas::Proceso::fijar_puertos`, `acpi::aml::evaluar_serializado`.
- `tareas::hilo_del_nucleo` y `sinc::ColaEspera` para el hilo «aparatos»;
  `objetos::Puerto::{encolar_usuario, esta_cerrado}` para los avisos.
- De `energia`: que llame `caliente::notificacion(ruta, valor)` ante las
  notificaciones ACPI 0x00, 0x01 y 0x03, y `registrar_participante` para S3.
- De `acpi`: `aml::puentes_raiz`, `aml::osc_pcie` y `otras::hest` para
  AER y las ranuras; `aml::{evaluar, existe, recorrer, recursos}`; de `cpu`: el vector `VECTOR_ERRORES_PCIE` despachado a
  `errores_pcie::interrupcion`.

### Contadores por función para estadísticas
Cada `Funcion` cuenta las interrupciones que se le dispararon (`disparar` suma
según sea MSI, MSI-X o INTx) y los fallos de DMA que informó la IOMMU
(`iommu::anotar_fallo`); `entrega_sin_esperar()` dice si está entregada o
retirada sin esperar. `interrupcion::vectores_reservados()` y
`ranuras_ocupadas(cpu)` cuentan lo asignado. Los usa [estadisticas](estadisticas.md).

## Se toca libremente
- `clases.rs` (nombres legibles de clases).
- Los textos del registro.
- La cantidad de vectores por CPU para programas (`VECTORES_POR_CPU`).

## No tocar sin revisar
- `ecam.rs#mapear_bus`: bus absoluto (E-003); `puntero` suma solo dispositivo, función y registro a lo ya mapeado.
- `aspm.rs#aplicar_enlace`: ver la declaración [aspm](aspm.md).
- `interrupcion.rs#liberar`: quitar receptor y esperar `en_curso`; orden de
  candados.
- `aparato.rs#soltar`: el orden de la devolución.
- `aparato.rs#bits_del_nucleo`: lo que el dueño no puede escribir.
- `caliente.rs#revisar`: qué se escribe y cuándo; orden de candados.
- `aparato.rs#desligar`: ida antes de revocar; nunca liberar.
- `errores_pcie.rs#preparar_hardware`: el comando de raíz va al final.
- `errores_pcie.rs#recuperar`: aquietar, reiniciar, restaurar, limpiar,
  desmarcar y avisar, en ese orden.

## Dónde tener más cuidado
- **ECAM (E-003).** La dirección de configuración usa siempre el número de
  bus absoluto: `base + (bus << 20) + (dispositivo << 15) + (función << 12) +
  registro`. La base de cada entrada de la MCFG es la del bus 0 del
  segmento; el bus inicial del rango solo dice qué parte existe y se mapea.
  En la máquina de César el rango empieza en el bus 0 y el error no se
  vería.
- **Sin remapeo de interrupciones** un aparato con bus maestro puede escribir
  cualquier mensaje MSI (es una escritura de DMA a 0xFEE0_0000) y el dueño
  puede reescribir la tabla MSI-X mapeando su BAR. Con remapeo, solo llega a
  las entradas de su propia tabla.
- **Sin IVRS ni DMAR** no hay aislamiento de DMA: se avisa al arrancar y
  `InfoAparato.iommu` es 0.
- **Al soltar no se duerme** (`al_cerrar_ultima_manija`): el reinicio de la
  función queda para la próxima entrega.
- **Candados.** Estado de la función → estado de la interrupción → líneas →
  asignación → ranura → acceso de la función → IOAPIC. La interrupción nunca
  toma el estado de la función. El dueño de un grupo se toma antes que el
  estado de la función.
- **Topología.** `caliente::TOPOLOGIA` es un cerrojo (duerme): se toma sin
  ningún candado giratorio, antes que el dueño del grupo y el estado de una
  función. La toman el hilo «aparatos», `AparatoRanura`, `AparatoBarTamano`,
  `AparatoVirtuales` y `errores_pcie::recuperar`. Con ella no se espera a un
  programa. `avisar` va sin candados giratorios tomados.
- **Aparato que se fue.** Lee todo unos: ningún valor leído de la
  configuración se usa sin comprobarlo, y toda espera tiene plazo.
- **AER.** Solo con el control concedido por `_OSC`; si el firmware no lo
  cede (o la HEST dice «primero el firmware»), el núcleo no escribe ningún
  registro de AER. La interrupción 0xF5 no toma candados de funciones. El
  hilo nunca duerme con candados giratorios tomados (al reiniciar un enlace
  tiene la topología); `avisar` va sin el estado de la
  función tomado.
- **Reinicios.** Duermen; nunca con un candado tomado. Mientras dura, la
  función (y las del mismo bus, si es reinicio de bus) queda marcada y nadie
  la toma ni la usa.

## Lo que falta
- DPC compartido con el firmware (EDR: `Notify` 0xF): esa notificación solo
  llega al receptor de notificaciones; el puerto no se libera.
- Si el camino carga más de lo que admite una función nueva, no se baja la
  carga del camino: se limita su tamaño de lectura. Una escritura del
  procesador nunca pasa de lo admitido; el tráfico entre pares sí podría.
- Las latencias de LTR salen de las que el firmware puso más arriba, no de la
  `_DSM` del puerto; si no hay, quedan en 0.
- No se renumeran buses ni se mueven ventanas del arranque para hacer lugar:
  lo que no cabe queda sin asignar o `DESCONOCIDO`.
- Una ranura sin control de energía no se apaga: solo se retira lo que tiene.
  Sin control de `_OSC`, `APAGAR` y `EXPULSAR` dan `NoSoportado`.
- Thunderbolt y USB4 solo con los túneles PCIe que ya creó el firmware: el
  núcleo no crea ni autoriza túneles.
- Despertar por PCI: el aviso de PME propio de los puertos raíz (sin pasar por ACPI) no se pide
  por `_OSC` ni se atiende; sin `_PRW` en el camino, la función no despierta al equipo.
- Funciones CardBus (cabecera 2): se registran, sin recorrer su bus.
- Nada de esto se probó: la máquina de César no tiene ranuras con conexión en
  caliente conocidas.

## Pruebas
Todavía no hay pruebas propias de esta pieza; se prueba arrancando en la
máquina de César ([D-035](../decisiones/D-035.md)): la lista de funciones del
registro debe coincidir con la del firmware, sin fallos de la IOMMU al
arrancar, y un manejador de modo usuario debe poder tomar un aparato,
mapear su BAR, recibir sus interrupciones y hacer DMA por su dominio. La
sección del [administrador](administrador.md) en `inicio` comprueba
`AparatoEventos`: ningún aviso sin cambios, y `ENTREGADO`/`SOLTADO` con
generaciones seguidas y el proceso que pidió el aparato. La sección de
[errores](errores.md) en `inicio` lee `ErroresAer` de cada puerto raíz y se
suscribe a `AparatoEventos` sin esperar avisos.
