---
id: ctl-red-igb
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/igb
depende_de: [biblioteca, controlador, intel-gbe]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-red-igb

Módulo de la familia `red`; el motor y lo común están en [intel-gbe](intel-gbe.md).
Investigación: [I-076](../investigacion/externa/I-076.md).

## Qué hace y qué promete
82575, 82576, 82580, DH89xxCC, I350, I354, I210 e I211. Cobre, SGMII (PHY por MDIO o
I²C), SerDes (con módulo SFP: lee su EEPROM y elige SerDes o SGMII) y 1000BASE-KX. Hasta 4 colas (2 en I211) con MSI-X. EEE en I350 en adelante
(cobre). MTU 9216. MAC de `RAL0` o de la NVM por puerto (iNVM en el I211).

## Dónde tener más cuidado
El modo del enlace sale de `CTRL_EXT` tal como lo dejó la NVM.

### Lo que falta
- El módulo SFP se mira al arrancar y al reiniciar el chip, no al enchufarlo en marcha.
- Sin DMA coalescing ni limitación térmica; sin las erratas del PHY ni del PLL del I210.
- Sin ahorro D3 del PHY al suspender.
- `WoL` en el segundo puerto depende de lo que permita la NVM (no se comprueba).

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna todavía: sin compilar ni probar en hardware.
