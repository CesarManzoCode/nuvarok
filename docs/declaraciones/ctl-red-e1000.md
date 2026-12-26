---
id: ctl-red-e1000
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/e1000
depende_de: [biblioteca, controlador, intel-gbe]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-red-e1000

Módulo de la familia `red`; el motor y lo común están en [intel-gbe](intel-gbe.md).
Investigación: [I-076](../investigacion/externa/I-076.md).

## Qué hace y qué promete
Intel 8254x PCI/PCI-X (82542 a 82547), incluidos los que emulan las máquinas virtuales.
Cobre con PHY por MDIC o fibra/SerDes con el PCS del MAC; EEPROM por `EERD` o bit a bit.
Una cola; MSI o línea; MTU hasta 9000; sin TSO en 82542/82543.

## Dónde tener más cuidado
El 82542 solo tiene MTU 1500 y no hace sumas.

### Lo que falta
- CE4100 (`8086:2e6e`): su MDIO está en otro bloque y su NVM es SPI aparte; el arranque
  falla diciéndolo.
- 82547: no anuncia ni admite semidúplex (en vez de la errata de su FIFO).
- Sin SmartSpeed ni SmartPowerDown del 82541/82547.
- Sin EEE (estos chips no lo tienen).

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna todavía: sin compilar ni probar en hardware.
