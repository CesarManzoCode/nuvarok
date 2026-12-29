---
id: ctl-wifi-realtek-n-usb
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/realtek-n-usb
depende_de: [controlador, biblioteca, realtek-wifi-n]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314, E-438, E-444, E-449]
zonas_protegidas: []
---

# ctl-wifi-realtek-n-usb

## Qué hace y qué promete
El WiFi USB Realtek 802.11n: 8188CU/8192CU, 8188EU, 8188FU, 8192EU, 8723AU y
8723BU. Pone el transporte USB (registros por el punto de control, varias
lecturas puestas a la vez, envío por los puntos bulk según la cola) y la lista
de aparatos; lo demás es [realtek-wifi-n](realtek-wifi-n.md). Toma solo la
interfaz del fabricante, para dejar las de Bluetooth a su controlador.

## Se toca libremente
La lista de identificadores, medidas de las lecturas y plazos.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- Cada lectura trae varias tramas con largos del aparato.
- Al parar hay que cancelar y recoger todo lo encolado.
- Después de apagar el chip se reinicia el aparato en el USB, sin lecturas ni envíos encolados (E-449).
- Al desenchufar, el transporte contesta `Ausente` y no vuelve a encolar.

## Pruebas
Ninguna automática. El 8188EUS `0bda:8179` funciona bien en la máquina real (dicho por César el
2026-12-29, con lo de E-444); antes veía las redes sin conectarse. En tres pruebas
posteriores de ese día no completó la conexión, por una marca del descriptor ya corregida; con el arreglo, ese mismo día pasó en la máquina real (E-449, dicho por César). Los demás chips están sin
probar. Datos según
[I-095](../investigacion/externa/I-095.md).

### Lo que falta
- 8710BU/8188GU y 8192FU: se toman y se rechazan con su nombre.
- Juntar varias tramas en una transferencia de envío.
- Suspensión selectiva del USB y despertar por red.
- Lo que falta de [realtek-wifi-n](realtek-wifi-n.md).
