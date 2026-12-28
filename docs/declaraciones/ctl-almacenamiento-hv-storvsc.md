---
id: ctl-almacenamiento-hv-storvsc
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/hv-storvsc
depende_de: [biblioteca, controlador, hba, scsi]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-almacenamiento-hv-storvsc

Los discos de Hyper-V: las controladoras SCSI e IDE sintéticas del VMBus, como módulo de
la familia `almacenamiento`; las unidades las lleva `hba`.
Investigación: [I-084](../investigacion/externa/I-084.md).

## Qué hace y qué promete
- Acuerda el protocolo (6.2, 6.0 o 5.1), busca unidades con REPORT LUNS y vuelve a mirar
  cuando el anfitrión avisa que enumeró o retiró.
- Ante una orden que no vuelve reinicia el bus y reabre el canal.
- Al dormir cierra el canal; al volver lo abre y negocia de nuevo.

## Dónde tener más cuidado
- Los datos van como un solo rango de páginas: solo el primer y el último tramo pueden
  quedar a mitad de página.
- El dominio de DMA es el directo que presta el VMBus (`CanalVmbus::dma`).

### Lo que falta
- Subcanales: usa un solo canal.
- Canal de fibra sintético (su GUID) y los nombres WWN.
- En una máquina de primera generación el disco IDE emulado sigue a la vista de
  `ctl-almacenamiento-ide`: el mismo disco puede aparecer dos veces.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
