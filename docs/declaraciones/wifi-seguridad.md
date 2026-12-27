---
id: wifi-seguridad
tipo: declaracion
capa: pieza
codigo: usuario/wifi-seguridad
depende_de: [biblioteca, controlador, cripto, paquetes]
decisiones: [D-011, D-017, D-029, D-041]
errores: [E-314]
zonas_protegidas:
  - ruta: usuario/wifi-seguridad/src/suplicante.rs
    huella: ""
    motivo: "El orden del saludo, el contador de repetición y no reinstalar una clave ya puesta: reinstalarla repite números de paquete y descubre lo cifrado."
  - ruta: usuario/wifi-seguridad/src/sae.rs
    huella: ""
    motivo: "WPA3: comprobar el elemento y el escalar del otro y no delatar la contraseña por el tiempo."
  - ruta: usuario/wifi-seguridad/src/proteccion.rs
    huella: ""
    motivo: "Los datos asociados, el nonce y la cuenta de paquetes de cada cifrado: un byte distinto deja de hablar con todos, y un nonce repetido rompe la clave."
  - ruta: usuario/wifi-seguridad/src/eap/tunel.rs
    huella: ""
    motivo: "Que la contraseña de empresa solo se diga dentro de un túnel con un servidor comprobado."
---

# wifi-seguridad

La seguridad de las redes Wi-Fi, sin tocar aparatos: recibe los bytes que llegan y dice qué
contestar y qué claves poner. La usa [wifi](wifi.md). Fuentes en
[I-072](../investigacion/externa/I-072.md).

## Qué hace y qué promete
| Módulo | Qué lleva |
|---|---|
| `rsn` | RSN, WPA de Microsoft y RSNXE: qué ofrece la red y qué se elige. |
| `llave`, `derivar` | EAPOL-Key y sus KDE; PMK, PTK y claves de grupo. |
| `suplicante`, `autenticador` | El saludo de 4 vías y el de grupo, como estación y como punto. |
| `sae` | WPA3 en los grupos 19 y 20: caza y picoteo, y hash-to-element. |
| `owe` | Redes abiertas que cifran (RFC 8110). |
| `ft`, `pmksa` | Cambio rápido entre puntos; PMK recordadas. |
| `eap` | 802.1X: TLS, TTLS y PEAP versión 0; dentro, MSCHAPv2, PAP, GTC o MD5. |
| `proteccion` | WEP, TKIP, CCMP, GCMP y BIP por software. |

- Elige siempre lo más fuerte que tengan los dos.
- WEP y TKIP están porque hay redes que solo tienen eso; no se eligen si hay otra cosa.
- Una trama con el MIC mal o con un número de paquete repetido se descarta y se cuenta.

## Se toca libremente
Los textos de los fallos.

## No tocar sin revisar
Las zonas protegidas. Después de cambiar un algoritmo, repetir los vectores de
[I-072](../investigacion/externa/I-072.md).

## Dónde tener más cuidado
- Los secretos se comparan en tiempo constante.
- El túnel TLS bloquea: corre en su hilo.

## Lo que falta
- PEAP versión 1, EAP-FAST, TEAP, EAP-PWD, EAP-SIM y EAP-AKA: se rechazan ofreciendo otro
  método.
- WPA3 de empresa de 192 bits: solo comprobado en papel, sin vector.
- Los datos que la firma de FT cubre en orden (RSNXE y RIC) no tienen vector de
  comprobación.

## Pruebas
Ninguna en el sistema. Los algoritmos se compararon fuera con vectores publicados: la lista,
y lo que no tiene, en [I-072](../investigacion/externa/I-072.md).
