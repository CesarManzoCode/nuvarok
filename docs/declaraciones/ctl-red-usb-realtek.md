---
id: ctl-red-usb-realtek
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/usb-realtek
depende_de: [red-usb, controlador, cripto]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314]
zonas_protegidas: []
---

# ctl-red-usb-realtek

## Qué hace y qué promete
RTL8150 (`rtl8150.rs`) y 8152, 8153, 8153B/C, 8155, 8156/B, 8157, 8159
(`inicio.rs`, `chip.rs`). Sumas, TSO, VLAN, filtro, contadores, despertar por
paquete o enlace, jumbo de 9000 (menos 8152). Los parches `rtl_nic/*.fw` se
leen con su resumen comprobado (`firmware.rs`); si falta el archivo, avisa cuál
y sigue con el código de fábrica.

## Se toca libremente
Las secuencias por versión, contra la fuente.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- El acceso OCP exige las máscaras de bytes correctas (`ocp.rs`).
- Un parche mal aplicado deja el chip mudo hasta desenchufarlo.

## Pruebas
Ninguna automática; nada probado en hardware. Fuentes en
[I-105](../investigacion/externa/I-105.md).

### Lo que falta
- `rtl8157-1.fw` y `rtl8159-1.fw` no se han visto: sin cotejar contra archivo.
- 8157 y 8159 sin ajustes propios del PHY. EEE como venga del chip.
- El 8153C (0x6400) se inicia como 8153B; 0x4800 como 8152 y 0x7400 como 8156B.
- RTL8150: sin sumas, VLAN ni despertar.
- 0x4c00 sin suma de recepción.
- Direcciones unicast de más: modo promiscuo. La lista de VLAN no se filtra en
  el chip.
- Velocidad fija solo 10 y 100.
