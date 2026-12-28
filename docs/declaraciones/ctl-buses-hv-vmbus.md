---
id: ctl-buses-hv-vmbus
tipo: declaracion
capa: pieza
codigo: usuario/controladores/buses/hv-vmbus
depende_de: [biblioteca, controlador, comun-globo]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-buses-hv-vmbus

El VMBus de Hyper-V, como módulo de la familia `buses` para el aparato `VMBUS` del ACPI.
Investigación: [I-084](../investigacion/externa/I-084.md).

## Qué hace y qué promete
- Conecta por el SynIC (versiones 4.0, 3.0, 2.4, 1.1 y 0.13), recibe las ofertas y las
  retiradas y publica cada canal de aparato como `Ofrecido::Vmbus`, con la instancia como lugar.
- Cada canal: anillos con GPADL, paquetes con y sin páginas, cargas aparte que copia a páginas
  suyas hasta el completado, memoria compartida, subcanales y un
  tramo libre de los rangos MMIO del `_CRS` (alineado a 1 MiB, para la memoria de video).
- Servicios de integración, que atiende él: latido, apagado y reinicio (los pide a quien decide
  la energía), hora (ajusta la de pared), intercambio de datos (cuenta nombre, versión y
  arquitectura; guarda y muestra lo que el anfitrión deja) y copias de respaldo.
- Memoria dinámica: informa la presión cada 2 s, presta páginas cuando el anfitrión las pide y
  las recupera cuando las devuelve.
- Al dormir cierra lo suyo y desconecta; al despertar conecta de nuevo y empareja los canales
  por su instancia.

## Dónde tener más cuidado
- El anfitrión escribe los anillos y la página de mensajes: todo índice y largo se comprueba.
- Memoria que el anfitrión puede seguir viendo (un GPADL que no confirmó soltar) no se
  devuelve: se deja sin usar.
- El candado del bus no se tiene mientras se espera una respuesta; el de un canal se toma antes
  que el del bus, nunca al revés.

### Lo que falta
- En las máquinas de primera generación, donde los rangos MMIO los da el puente PCI y no el
  `VMBUS` del ACPI, pedir un tramo contesta que no hay.
- Una sola CPU: mensajes y canales van a la CPU 0.
- Sin agregar memoria en caliente (se contesta que no) ni reportar páginas libres.
- Copias de respaldo: no se pueden congelar los sistemas de archivos y se le dice al anfitrión.
- Intercambio de datos: sin consultar ni fijar direcciones IP (se contesta fallo).
- La hora no descuenta el viaje del mensaje.
- La copia de archivos del anfitrión la atiende [ctl-integracion-hyperv](ctl-integracion-hyperv.md).
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
