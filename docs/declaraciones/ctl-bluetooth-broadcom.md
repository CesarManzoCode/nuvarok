---
id: ctl-bluetooth-broadcom
tipo: declaracion
capa: pieza
codigo: usuario/controladores/bluetooth/broadcom
depende_de: [controlador, bluetooth-transporte]
decisiones: [D-011, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-bluetooth-broadcom

## Qué hace y qué promete

Los Bluetooth de Broadcom de los BCM20702 en adelante, por USB y por UART H4:
identifica por `lmp_subver`, sube el parche `.hcd` de `brcm/`, cambia la
velocidad, trae la voz a HCI y fija la dirección que dé el ACPI. Fuentes: I-114.

## Se toca libremente
- Las tablas de nombres y de reglas; textos.

## No tocar sin revisar
Nada.

## Dónde tener más cuidado
- Sin archivo de parche el chip sigue con lo de su ROM y se avisa.

## Lo que falta
| Falta | Lo que contesta el código |
|---|---|
| BCM4377 y BCM4378 de Apple por PCIe | es otro transporte: sin regla |
| Sueño de la UART (orden 0xfc27) y despertar | no se manda; el chip no duerme |
| Relojes especiales por encima de 3 Mbaud | se usan 3 Mbaud |
| Volcado | no se reconoce ninguno |
| Probar en una máquina | sin probar |

## Pruebas
Ninguna.
