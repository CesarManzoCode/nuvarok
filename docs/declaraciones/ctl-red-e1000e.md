---
id: ctl-red-e1000e
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/e1000e
depende_de: [biblioteca, controlador, intel-gbe]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-red-e1000e

Módulo de la familia `red`; el motor y lo común están en [intel-gbe](intel-gbe.md).
Investigación: [I-076](../investigacion/externa/I-076.md).

## Qué hace y qué promete
82571 a 82583, 80003ES2LAN e integrados ICH8 a PCH (82577 a I219). Cobre, y SerDes en
8257x. Reparte el MDIO con el firmware; en I218 en adelante saca al PHY de ULP y SMBus;
apaga K1 en los PCH. Dos colas en 82571/2/4 y 80003 (MSI-X en 82574). NVM por `EERD` o
flash. Despertar por red (desde el 82577, por el PHY). EEE en 82579 en adelante. MTU:
1500 en 82573 e ICH8, 4074 en 82577/82578, 9000 en los demás (con la errata del 82579 en
adelante). Vacía los anillos del I219 antes de reiniciarlo. Aplica las erratas del MAC y
de ASPM, y las rarezas de GG82563, IFE e IGP3.

## Dónde tener más cuidado
La secuencia de ULP y `LANPHYPC` habla con el Management Engine: es lo más sensible y lo
que primero hay que probar en una máquina real.

### Lo que falta
- Sin ahorro D3 del PHY ni entrada en ULP al suspender (el PHY queda despierto).
- En ICH8/9/10 no se programa el ahorro D0/D3 (`LPLU`) ni la reducción de IGP3 al apagar.
- Sin los ajustes al PHY de 82578 ni los tiempos de K1 por velocidad de I218 LP.
- Las direcciones de unicast extra en 82579 en adelante van por promiscuo.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna todavía: sin compilar ni probar en hardware.
