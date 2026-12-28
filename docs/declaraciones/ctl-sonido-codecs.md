---
id: ctl-sonido-codecs
tipo: declaracion
capa: pieza
codigo: usuario/controladores/sonido/codecs-soc
depende_de: [controlador, codecs-soc]
decisiones: [D-029, D-061]
errores: [E-314]
zonas_protegidas: []
---

# ctl-sonido-codecs

## Qué hace y qué promete

Módulo de la familia `sonido` para los códecs y amplificadores que el ACPI
describe en I²C o SPI. Se elige por nombre ACPI y entrega el `CodecSonido` de
[codecs-soc](codecs-soc.md); la tarjeta le da las muestras por I²S o TDM. Pasa
a la biblioteca lo que el servicio entrega del equipo (`Contexto::datos`, con la
calibración de las variables UEFI; nunca el recurso,
[E-423](../errores/E-423.md)). Los
periféricos SoundWire no pasan por él.

## Se toca libremente
La lista de reglas, al ritmo del catálogo de `codecs-soc`.

## No tocar sin revisar
Sin zonas protegidas.

## Dónde tener más cuidado
Cada nombre de las reglas tiene que estar en el catálogo de la biblioteca.

## Lo que falta
Lo de [codecs-soc](codecs-soc.md): un chip que no está en las reglas no carga.

## Pruebas
No tiene. Sin compilar ni probar.
