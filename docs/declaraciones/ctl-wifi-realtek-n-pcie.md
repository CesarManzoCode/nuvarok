---
id: ctl-wifi-realtek-n-pcie
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/realtek-n-pcie
depende_de: [controlador, biblioteca, realtek-wifi-n]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314]
zonas_protegidas: []
---

# ctl-wifi-realtek-n-pcie

## Qué hace y qué promete
Las placas PCI Express Realtek 802.11n: 8188CE, 8192CE, 8188EE, 8192EE, 8723AE
y 8723BE. Pone el transporte (registros en el BAR 2, un anillo de envío por
cola y uno de recepción, con la forma propia del 8192EE; interrupciones por MSI
si la hay) y la lista de aparatos; lo demás es
[realtek-wifi-n](realtek-wifi-n.md).

## Se toca libremente
La lista de identificadores y las medidas de los anillos.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- El dueño de un descriptor se escribe al final, tras `publicar`.
- Índices y largos que escribe el chip se comprueban antes de usarlos.

## Pruebas
Ninguna automática, nunca compilado y nada probado en hardware. Datos según
[I-095](../investigacion/externa/I-095.md).

### Lo que falta
- 8192SE y 8192DE: se toman y se rechazan.
- El ASPM y los arreglos de configuración PCI propios de algunos puentes.
- DMA de más de 32 bits.
- Lo que falta de [realtek-wifi-n](realtek-wifi-n.md).
