---
id: ctl-buses-virtio-mmio
tipo: declaracion
capa: pieza
codigo: usuario/controladores/buses/virtio-mmio/
depende_de: [biblioteca, controlador, controladores-comun/buses]
decisiones: [D-011, D-021, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-buses-virtio-mmio

## Qué hace y qué promete
El transporte virtio sobre memoria (virtio 1.3, 4.2) de las máquinas virtuales sin PCI, descritas en el ACPI como `LNRO0005`. Versiones 2 y 3, y la 1 antigua. Ofrece el aparato como `AparatoVirtio`; una ranura con tipo 0 no ofrece nada. Fuentes: [I-084](../investigacion/externa/I-084.md).

## Se toca libremente
El tope de colas que se cuentan.

## No tocar sin revisar
- El DMA va siempre por el dominio sin traducción: un aparato del ACPI no tiene IOMMU propia.

## Dónde tener más cuidado
- Una sola interrupción para todo: llega con el número de aviso del primero que la pidió, y el controlador del tipo revisa colas y configuración ante cualquiera.
- Los registros de control se acceden solo de 32 bits.

## Lo que falta
- Aparatos declarados por el árbol de dispositivos o por la línea de órdenes: no hay quien los describa en x86 sin ACPI.
- Regiones de memoria compartida y `NOTIFICATION_DATA`: no se usan.

## Pruebas
Ninguna: hace falta un anfitrión virtio en memoria.
