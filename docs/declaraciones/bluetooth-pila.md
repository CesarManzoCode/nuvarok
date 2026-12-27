---
id: bluetooth-pila
tipo: declaracion
capa: pieza
codigo: usuario/bluetooth-pila
depende_de: [controlador, cripto]
decisiones: [D-011, D-017, D-029]
errores: []
zonas_protegidas:
  - ruta: usuario/bluetooth-pila/src/smp.rs#Smp
    huella: ""
    motivo: "De su máquina de estados depende la seguridad: el orden de las comprobaciones (confirmación, DHKey Check, claves reflejadas o de depuración, tamaño de clave) no es intercambiable."
  - ruta: usuario/bluetooth-pila/src/seguridad.rs#Clasico
    huella: ""
    motivo: "Decide cuándo un número autentica de verdad y qué claves de enlace se guardan."
  - ruta: usuario/bluetooth-pila/src/vinculos.rs#Vinculos
    huella: ""
    motivo: "Formato guardado en disco: cambiarlo pierde los emparejamientos."
  - ruta: usuario/bluetooth-pila/src/l2cap.rs#L2cap
    huella: ""
    motivo: "Todo dato del otro extremo entra por aquí: largos, identificadores de canal y créditos se comprueban."
---

# bluetooth-pila

## Qué hace y qué promete

La pila sin hardware: recibe paquetes HCI, entrega los que hay que mandar
(`Pila::salida`), cuenta `Suceso`s y pide el próximo plazo (`plazo`, `tic`). No
espera nunca y no guarda nada por sí sola: los vínculos salen con
`guardar_vinculos`.

- **HCI** BR/EDR y LE: arranque según lo que el chip dice soportar, créditos por
  clase de búfer (ACL, LE, ISO), anuncios y búsqueda heredados y extendidos,
  PHY 2M y codificada, privacidad, canales isócronos (CIG, CIS, BIG).
- **L2CAP**: básico, ERTM, continuo, LE con créditos (también el modo mejorado
  entrante) y canales fijos.
- **SDP** cliente y servidor; **ATT/GATT** cliente y servidor, lecturas y
  escrituras largas y firmadas; **RFCOMM** con control de flujo por créditos.
- **Seguridad**: SMP heredado y Secure Connections, todos los métodos menos
  fuera de banda, claves cruzadas entre transportes; SSP y PIN en BR/EDR.
  Se exige una clave de 7 bytes o más. Las claves de depuración se rechazan.
- **GAP**: visibilidad, búsqueda, conexión, reconexión a los de confianza; los
  anuncios de difusiones de audio llegan aparte (`Suceso::Difusion`).
- **Voz**: abre y acepta enlaces síncronos CVSD o transparentes (mSBC); no
  codifica audio.

## Se toca libremente
- Textos, tamaños de cola y créditos, plazos propios.

## No tocar sin revisar
- SMP y emparejamiento clásico: ver las zonas.
- El formato de `Vinculos`.
- L2CAP frente a datos del otro extremo.

## Dónde tener más cuidado
- Los multibyte van en el orden del aire (menos significativo primero); SDP y
  los UUID de 128 bits en SDP, al revés.
- Todo contador que venga del otro extremo usa aritmética comprobada.

## Lo que falta
| Falta | Lo que contesta el código |
|---|---|
| EATT | no se ofrece; ATT por el canal fijo |
| Emparejamiento fuera de banda | se contesta que no hay datos |
| Huella de la base en el servidor GATT | no se ofrece (la caché del cliente la lleva el servicio) |
| Órdenes de anuncios periódicos (emitir o sincronizar) | las arma el perfil con `Pila::orden` |
| Fin y pérdida de un BIG | llegan como `Suceso::EventoLe` |
| Abrir L2CAP en modo mejorado con créditos | se abre con créditos LE |
| Códecs de voz | el perfil entrega y recibe las muestras o tramas |

## Pruebas
Ninguna.
