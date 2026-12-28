---
id: anfitriones
tipo: declaracion
capa: base
codigo: nucleo/src/anfitriones/
depende_de: [nucleo, comun]
decisiones: [D-021, D-031, D-054]
errores: []
zonas_protegidas: []
---

# anfitriones

## Qué hace y qué promete
Lo de dentro de una máquina virtual que solo puede hacer el núcleo. Sin el bit «hay hipervisor» de CPUID no hace nada: en una máquina real no cambia ningún comportamiento. Fuentes: [I-084](../investigacion/externa/I-084.md).

- **Detección** (`Tipo`): KVM, Hyper-V, Xen, VMware, VirtualBox u otro, por la firma CPUID en 0x40000000..0x40010000. Si hay hojas de Hyper-V y además las propias del anfitrión, ganan las propias.
- **Frecuencia del TSC**: la que anuncian KVM y VMware (hoja base + 0x10) o Hyper-V (MSR 0x40000022); `tsc::calibrar` la usa antes de medir.
- **Reloj** (`reloj.rs`): sin TSC invariante, el monotónico sale de `kvmclock`, del `pvclock` de Xen o de la página (o el contador) de referencia de Hyper-V, antes que del HPET.
- **KVM**: `PV EOI` (`apic::eoi` se salta la escritura cuando el anfitrión lo dice) y
  `async-pf`: ante el fallo de una página que el anfitrión está trayendo, el hilo de usuario
  duerme y corre otro, hasta la interrupción de «página lista».
- **Hyper-V**: identidad del huésped, página de hiperllamadas, SynIC y SINT2 en la CPU 0, `HvCallPostMessage`, `HvCallSignalEvent`, fin de mensaje.
- **Xen (HVM)**: página de hiperllamadas, `shared_info`, sucesos por vector, puertos sin conectar, anillo de XenStore, marcos de la tabla de permisos. Desenchufa los discos y las redes emulados antes de enumerar el PCI y al volver de S3. Presta y recupera páginas para el globo (quedan fijadas en el núcleo aunque muera quien las prestó).
- **VMware**: la puerta trasera, solo con las órdenes de sus servicios (entre ellas las cuatro del portapapeles de texto).

## Llamadas
`Anfitrion` (292, escalar) y `AnfitrionObjetos` (293, entrega manijas), con el recurso `Anfitrion` (20) y las operaciones de `comun::llamadas::{operacion_anfitrion, objetos_anfitrion}`. En el espacio de usuario, `biblioteca::anfitrion`. El recurso lo recibe el servicio `buses`.

- `PEDIR_APAGADO`: eventos `APAGADO_PEDIDO` / `REINICIO_PEDIDO` para quien decide la energía; sin nadie que escuche, el núcleo apaga o reinicia en orden.
- `HORA`: pone la hora de pared (no el RTC).
- `MEMORIA`: la memoria total o la libre del huésped, para quien la presta al anfitrión.
- `DOMINIO`: un dominio DMA sin traducción, para lo que el anfitrión lee por dirección física.
- `XEN_PRESTAR` / `XEN_RECUPERAR`: el globo de Xen; solo memoria anónima, hasta 1 MiB por bloque.

## Se toca libremente
Añadir operaciones con números nuevos.

## No tocar sin revisar
- La página de hiperllamadas va en el código del núcleo (`.text.nuvarok_anfitrion`) y la llena el anfitrión por su dirección física.
- Toda página entregada al anfitrión (SynIC, TSC, `shared_info`, tabla de permisos, relojes) no se libera nunca.
- Los MSR del SynIC son de la CPU 0; no se toman candados alrededor de una llamada a otra CPU.

## Dónde tener más cuidado
- Las interrupciones del anfitrión son `Fuente::Anfitrion` (por flanco); las dispara este módulo, no la tabla de vectores de aparatos.
- Al volver de S3, `kvmclock` y `PV EOI` se vuelven a registrar en cada CPU; VMBus y Xen los rehace su módulo con `HYPERV` / `XEN`.
- El núcleo no sigue quién tiene un permiso de Xen: si muere el proceso que concedió páginas, el anfitrión las conserva mapeadas.

## Lo que falta
- Tiempo robado, TLB e IPI paravirtuales: no se usan.
- Xen PV y PVH (arranque sin firmware) no se soportan; tampoco la suspensión y migración propias de Xen.

## Pruebas
Ninguna: hace falta correr dentro de cada anfitrión.
