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
8257x. Reparte el MDIO con el firmware; en I217 en adelante saca al PHY de ULP y SMBus y
apaga K1. Dos colas en 82571/2/4 y 80003 (MSI-X en 82574). NVM por `EERD` o flash.
MTU 9000 en 82571/2/4, 80003, ICH9 e ICH10; 1500 en los demás.

## Dónde tener más cuidado
La secuencia de ULP y `LANPHYPC` habla con el Management Engine: es lo más sensible y lo
que primero hay que probar en una máquina real.

### Lo que falta
- Despertar desde 82577 en adelante (lo hace el PHY): `despertar_con` contesta `no_soportado`.
- EEE apagado o como lo deje el firmware; sin ahorro D3 del PHY (`dormir` no lo apaga).
- I219: sin el vaciado de anillos previo al reinicio.
- Tramas grandes en 82573, 82583, ICH8 y 82577 en adelante.
- Sin las rarezas de IGP3/IFE ni del PHY GG82563 (kumeran) del 80003.
- Las direcciones de unicast extra en 82579 en adelante van por promiscuo.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna todavía: sin compilar ni probar en hardware.
