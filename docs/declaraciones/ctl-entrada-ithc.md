---
id: ctl-entrada-ithc
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/ithc
depende_de: [biblioteca, controlador, hid]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-entrada-ithc

Módulo de la familia `entrada` ([entrada](entrada.md)): el controlador táctil de
Intel (THC) de las generaciones 11 a 13, un aparato PCI que habla por SPI con el
digitalizador. Investigación: [I-120](../investigacion/externa/I-120.md).

## Qué hace y qué promete
- Órdenes SPI para los descriptores y las características; los informes llegan por
  un anillo de DMA con MSI. Todo sale como HID; los mapas de calor los procesa
  [hid](hid.md).

## Dónde tener más cuidado
- El aparato escribe en la memoria que se le da: los largos que dice se
  comprueban antes de copiar.

## Lo que falta
- El modo QuickSPI se configura con un `_DSM` del aparato PCI, y un módulo PCI no
  recibe su nodo de ACPI: si no está la firma de la configuración, se dice y no
  arranca.

## Pruebas
Sin pruebas automáticas; no se ha probado con el aparato.
