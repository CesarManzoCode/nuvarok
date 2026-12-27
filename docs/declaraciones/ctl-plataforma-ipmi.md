---
id: ctl-plataforma-ipmi
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/ipmi
depende_de: [controlador, plataforma]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-ipmi

El controlador de gestión (BMC) por IPMI 2.0. Fuentes en [I-117](../investigacion/externa/I-117.md).

## Qué hace y qué promete
- Interfaces KCS, SMIC, BT y SSIF, por ACPI (IPI0001), PCI (clase 0C07), I²C o la
  tabla SMBIOS (tipo 38) cuando nada más lo declara; un SSIF que ponga SMBIOS se publica en el
  SMBus del conjunto de chips.
- Sensores del SDR, los últimos 32 sucesos, ficha FRU, estado del chasis y vigilante del BMC.
- Cualquier orden en crudo por la parte 0.

## Se toca libremente
Textos y unidades.

## No tocar sin revisar
La conversión de lecturas (M, B y exponentes).

## Dónde tener más cuidado
Las órdenes en crudo pueden apagar el equipo: las manda quien el usuario deje.

## Pruebas
Ninguna: sin compilar ni probar en hardware.

## Lo que falta
- SMBIOS solo se busca en la zona de 0xF0000: en los equipos que arrancan solo por UEFI el núcleo
  tiene que dar su dirección (la conoce y no hay llamada que la entregue).
- Serie por red y configuración de LAN: solo por órdenes en crudo.
- Sensores no lineales y registros compactos del SDR: no salen como sensores.
- Interrupciones del BMC: el registro de sucesos se consulta cada 30 s.
