---
id: modem
tipo: declaracion
capa: pieza
codigo: usuario/modem
depende_de: [controlador, biblioteca, buses, red]
decisiones: [D-011, D-017, D-029, D-031, D-035]
errores: [E-314]
zonas_protegidas:
  - ruta: usuario/modem/src/fcc.rs
    huella: ""
    motivo: "Desbloquear la radio solo con el procedimiento publicado de cada equipo y cuando el usuario lo ordena: una radio fuera de su homologación tiene consecuencias legales."
  - ruta: usuario/modem/src/esim.rs
    huella: ""
    motivo: "Borrar o desactivar un perfil de eSIM puede dejar al usuario sin línea y sin forma de recuperarla."
---

# modem

Los módems celulares: la biblioteca de sus protocolos (`usuario/modem`), la familia `modem`
que [buses](buses.md) aloja (`usuario/buses/src/modem`), el trait de sus controladores
([controlador](controlador.md), `familias/modem.rs`) y lo común de los módems USB
(`usuario/controladores-comun/modem-usb`). Investigación:
[I-106](../investigacion/externa/I-106.md).

## Qué hace y qué promete

### Partes
| Archivo | Para qué |
|---|---|
| `modem/mbim`, `qmi`, `at` | los tres protocolos, directos o uno dentro del otro |
| `modem/sms`, `esim`, `fcc` | mensajes, perfiles de la eSIM y desbloqueo de radio |
| `modem/ncm`, `qmap`, `ppp`, `marco` | cómo viajan los paquetes IP |
| `modem/ethernet` | presenta la IP desnuda como Ethernet a [red](red.md) |
| `buses/modem/nucleo` | un hilo para todos los módems: conversación, conexión y datos |
| `buses/modem/aparato` | junta las funciones de un mismo módem |
| `buses/modem/ordenes` | las órdenes del usuario (`ayuda` las enumera) |

- Un solo servicio: la familia va en `buses`, sin un proceso más.
- Los datos entran a la red como una interfaz que ofrece otro servicio, con anillos en
  memoria compartida.
- Órdenes: estado, PIN y PUK, radio, operadores, señal, bandas, APN, conectar y
  desconectar, itinerancia, datos usados, SMS, eSIM (listar, activar, desactivar, borrar,
  apodo, EID), FCC, despertar y reiniciar.

## Se toca libremente
Mensajes, textos y órdenes nuevas que solo lean.

## No tocar sin revisar
- `fcc.rs`: solo procedimientos publicados, y nunca sin orden del usuario.
- `esim.rs`: borrar y desactivar perfiles.

## Dónde tener más cuidado
- Todo lo que llega del módem es ajeno: largos y desplazamientos se comprueban.
- Un PIN mal puesto tres veces bloquea la SIM; el PUK mal puesto, la inutiliza. No se
  reintenta solo.

## Lo que falta
- Que no se ha compilado ni probado con un módem.
- Guardar el APN y las preferencias entre arranques.
- Descargar perfiles de eSIM (hace falta el servidor SM-DP+ por HTTPS).
- El desbloqueo FCC que usa la huella SMBIOS del equipo y el del XMM7360 (XMMRPC).
- MBIM que solo está en otra configuración USB del aparato: no se cambia de configuración.
- QMI antiguo sin IP desnuda (tramas 802.3).
- PPP solo se usa donde no hay camino de datos propio.
- Contadores de datos cuando el módem solo habla AT.

## Pruebas
No tiene.
