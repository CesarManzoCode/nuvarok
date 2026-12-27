---
id: iommu
tipo: declaracion
capa: base
codigo: nucleo/src/aparatos/iommu/
depende_de: [nucleo, comun, acpi, cpu, ioapic, memoria, reloj, sinc, registro, aparatos, energia]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas:
  - ruta: nucleo/src/aparatos/iommu/amd/mod.rs#iniciar
    huella: ""
    motivo: "Orden de encendido de la IOMMU: todas las entradas de la tabla de aparatos escritas (bloqueadas salvo lo que pide el firmware) antes de encender la unidad, y después invalidar todo. Encender antes deja pasar DMA sin traducir o con entradas viejas del firmware."
  - ruta: nucleo/src/aparatos/iommu/amd/mod.rs#poner_dominio
    huella: ""
    motivo: "Cambiar el dominio de un aparato es escribir la entrada y después invalidar la entrada y las páginas del dominio anterior, esperando COMPLETION_WAIT. Si se suelta el dominio viejo antes de esa espera, la IOMMU puede seguir usando tablas ya liberadas."
  - ruta: nucleo/src/aparatos/iommu/amd/tablas.rs#drop
    huella: ""
    motivo: "Un dominio se invalida entero antes de liberar sus tablas y su número; si la invalidación falla, se pierden a propósito (es preferible a que la IOMMU lea memoria reutilizada)."
  - ruta: nucleo/src/aparatos/iommu/amd/unidad.rs#ejecutar
    huella: ""
    motivo: "Cada lote de comandos termina con COMPLETION_WAIT y su semáforo en memoria; sin esa espera, una invalidación no garantiza nada."
  - ruta: nucleo/src/aparatos/iommu/vtd/mod.rs#tomar
    huella: ""
    motivo: "Orden de encendido de VT-d: apagar lo del firmware (traducción, remapeo, cola), cola propia, tabla raíz e invalidar todo; después remapeo, reposo, traducción y al final la memoria protegida (PMR). En modo escalable la cola de 256 bits va antes que la raíz."
  - ruta: nucleo/src/aparatos/iommu/vtd/contexto.rs#dirigir
    huella: ""
    motivo: "Un contexto cambia con una sola escritura de 16 bytes y después se invalida contexto, PASID, IOTLB y TLB del aparato, en ese orden. Lo viejo se suelta solo si la unidad confirmó."
  - ruta: nucleo/src/aparatos/iommu/vtd/cola.rs#descriptor
    huella: ""
    motivo: "Formato de los descriptores de invalidación. Uno inválido detiene la cola de la unidad."
  - ruta: nucleo/src/aparatos/iommu/vtd/tablas.rs#drop
    huella: ""
    motivo: "Igual que en AMD: invalidar antes de liberar; si falla, las tablas y el número se pierden a propósito."
  - ruta: nucleo/src/aparatos/iommu/vtd/remapeo.rs#fijar_con
    huella: ""
    motivo: "Formato de la entrada de remapeo. Un bit reservado o un identificador equivocado apaga la interrupción de un aparato."
---

# iommu

Aislamiento del DMA y remapeo de interrupciones, con AMD-Vi (tabla IVRS) e
Intel VT-d (tabla DMAR). Investigación: [I-012](../investigacion/externa/I-012.md)
(AMD) e [I-059](../investigacion/externa/I-059.md) (Intel). La parte de Intel
está escrita el 2026-12-25 sin compilar ni probar en ninguna máquina.

## Qué hace y qué promete

### Interfaz común (`iommu/mod.rs`)
Una máquina tiene uno de los dos fabricantes; cada función lleva el pedido al
que está encendido.
- `Dominio` (`para(f)`, `numero`, `bits_bus`, `mapear`, `desmapear`),
  `mapear_identidad`, `poner_dominio(f, Some | None)`, `cubre(f)`,
  `rangos_firmware(f)`, `unidad(i)`.
- `TablaInterrupciones` (`nueva(f, entradas)`, `fijar`, `limpiar`,
  `mensaje`), `remapea(f)`, `poner_interrupciones`, `quitar_interrupciones`,
  `invalidar_interrupciones`.
- `agregar_funcion(&mut f, ancestros)`: antes de publicar una función que
  apareció en marcha, anota su unidad y su identificador y la deja como a las
  del arranque. `ancestros`, del puente más cercano a la raíz.
  `quitar_funcion(f)`: bloquea el identificador de una que se fue; no toca su
  configuración. `mismo_solicitante(f, g)` dice si la IOMMU no las distingue.
  El grupo por ACS lo da `grupos::companeras(funciones, i)`.
- `reponer_antes_de_ioapics()`: Intel, al despertar de S3 y de S4 (`None` en
  AMD). `reencender()`: AMD, solo al restaurar una imagen.
  `apagar_para_salir()`: Intel, antes de apagar, reiniciar o entrar a S4.
- `funcion_acpi(info)`: cómo ve la IOMMU a un aparato que solo existe en ACPI
  (una `Funcion` sin configuración, solo con su identificador y su unidad); con
  ella valen `cubre`, `Dominio::para`, `poner_dominio` y `rangos_firmware`. En
  AMD lo nombra la entrada 0xF0 de la IVRS (`_HID` y `_UID`); en Intel, el ANDD
  de la DMAR (su ruta) y el alcance de tipo 5 con su número. Fuentes en
  [I-129](../investigacion/externa/I-129.md).
- Fallos: de cada aparato se registran 8 por segundo; con 256 en un segundo
  se le apaga el bus maestro.

Todo aparato arranca bloqueado salvo para la memoria que el firmware declara, y
vuelve a eso cuando se suelta.

### AMD-Vi (`iommu/amd/`)
- Todo aparato arranca bloqueado (entrada válida sin traducción ni
  permisos) salvo lo que el firmware necesita: los rangos IVMD se mapean en
  identidad en un dominio propio, y solo lo que la IVRS marca como no
  traducible pasa directo. La IOMMU misma se ve con identidad.
- Cada aparato entregado que pide `AparatoDominioDma` tiene su dominio
  (tablas de 4 niveles, 48 bits). Las funciones que la IOMMU ve con el mismo
  DeviceID (alias de puentes PCIe a PCI) comparten dominio.
- Remapeo de interrupciones solo si cada IOAPIC de la MADT figura en la IVRS;
  si no, se avisa y los mensajes van directos.
- Eventos de fallo al registro del núcleo, por interrupción MSI de la IOMMU
  o, si no tiene, sondeo cada 250 ms. Un aparato con más de 256 fallos por
  segundo queda con el bus maestro apagado.
- `reencender()`: cada unidad que el firmware apagó vuelve a recibir su tabla
  de aparatos y su anillo de comandos, se enciende, se invalida todo y se
  reprograma su MSI de eventos con el mismo vector.

### Intel VT-d (`iommu/vtd/`)
- **DMAR** (`dmar.rs`): DRHD, RMRR, ATSR, RHSA, ANDD, SATC y SIDP, con los
  alcances resueltos por su camino de puentes. Un aparato es de la unidad que lo
  nombra a él o a un puente suyo; si ninguna, de la general de su segmento. Si
  su unidad no se pudo usar, no pasa a otra: queda sin aislamiento, y se dice.
- **Unidad** (`unidad.rs`): dirección 0 o capacidades en todo unos o ceros se
  dice y se sigue sin ella. Usa modo escalable con segundo nivel si lo tiene;
  con primer nivel si es lo único; si no, el heredado. De 3 a 5 niveles según
  SAGAW y MGAW.
- **Dominios** (`tablas.rs`): de una sola unidad; hojas de 4 KiB, 2 MiB y
  1 GiB. Desmapear parte de una hoja grande da `ArgumentoInvalido` y la deja.
  «Solo escribir» también deja leer en primer nivel y en unidades sin ZLR.
- **Invalidación** (`cola.rs`): cola con espera y plazo (200 ms; 2 s con TLB de
  aparato), o registros si no hay cola. Tras un error, dice la causa, deja la
  cola andando y devuelve `Hardware`.
- **Remapeo** (`remapeo.rs`): en todas las unidades o en ninguna; exige que cada
  IOAPIC figure en la DMAR y, con x2APIC, destinos de 32 bits. Una tabla de
  65 536 entradas por unidad; cada función usa un tramo a su nombre.
- **Fallos** (`fallos.rs`): causa traducida, aparato, dirección y registro
  crudo, por interrupción propia o sondeo de 250 ms.
- **ATS**: solo en los aparatos que la DMAR dice que lo exigen.
- **RMRR**: en reposo se mapea siempre; al entregar el aparato también, salvo en
  los controladores USB, que ya se le quitaron al firmware.
- **Rarezas** (`rarezas.rs`, fuentes en I-059): gráficas de la serie 4, Ironlake
  y Broadwell pasan sin traducir (o su unidad entera, si es solo de gráficas o
  no tiene modo de paso); la serie 4 vacía los búferes aunque no lo anuncie.
- **Salir**: se apaga el bus maestro de lo cubierto y después cada unidad. La
  traducción de una unidad solo de gráficas se deja encendida: su apagado puede
  no terminar.

## Se toca libremente
Los textos del registro, los límites de fallos y el periodo de sondeo.

## No tocar sin revisar
- `amd/mod.rs#iniciar`: entradas antes de encender, invalidar todo después.
- `amd/mod.rs#poner_dominio`: escribir, invalidar, esperar, y recién entonces
  soltar lo viejo.
- `amd/tablas.rs#drop` y `vtd/tablas.rs#drop`: invalidar antes de liberar; si
  falla, perder.
- `amd/unidad.rs#ejecutar`: cada lote termina con COMPLETION_WAIT.
- `vtd/mod.rs#tomar`, `vtd/contexto.rs#dirigir`, `vtd/cola.rs#descriptor`,
  `vtd/remapeo.rs#fijar_con`: orden y formatos de arriba.

## Dónde tener más cuidado
- Candados de VT-d: contextos → aparatos con ATS del dominio → cola → fallos →
  acceso de la función. Las esperas giran con las interrupciones apagadas.
- Las esperas de VT-d usan el TSC: al despertar de S3 el reloj aún no está.
- Con el remapeo encendido, un mensaje de formato directo se rechaza: todo MSI
  de un aparato debe salir de `TablaInterrupciones::mensaje`.

## Lo que falta
- **AMD tras S3**: no se vuelve a encender; queda como la deje el firmware.
- **Interrupciones directas a un huésped** (posted interrupts): no; la
  virtualización del núcleo solo usa SVM de AMD.
- **PASID, pedidos de página (PRI) y traducción anidada** para los aparatos: se
  rechazan y se informan como fallo. El modo escalable se usa solo con el PASID 0.
- **Primer nivel de 5 niveles**: se usan 4 (47 bits de bus).
- **Mensajes directos del HPET**: cerrados con el remapeo; el núcleo no los usa.
- **Funciones virtuales (SR-IOV)**: el núcleo no las enciende.
- **Nodo de memoria** de cada unidad (RHSA): se muestra; las tablas no se piden
  en ese nodo.

## Pruebas
Ninguna de VT-d: hace falta una máquina Intel. En la de César (AMD) hay que
comprobar que todo sigue igual: una línea «unidad … encendida», remapeo «sí» y
ningún fallo al arrancar.
