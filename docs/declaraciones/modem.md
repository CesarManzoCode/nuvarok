---
id: modem
tipo: declaracion
capa: pieza
codigo: usuario/modem
depende_de: [controlador, biblioteca, buses, red]
decisiones: [D-011, D-017, D-029, D-031, D-035]
errores: [E-314, E-420, E-430, E-432]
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
| `modem/xmmrpc` | el control del XMM7360 (XMMRPC), con AT para lo demás |
| `modem/descarga` | la descarga de perfiles eSIM desde el servidor del operador |
| `modem/mando` | las operaciones de los programas con la familia |
| `modem/ncm`, `qmap`, `ppp`, `marco` | cómo viajan los paquetes IP |
| `modem/ethernet` | presenta la IP desnuda como Ethernet a [red](red.md) |
| `buses/modem/nucleo` | un hilo para todos los módems: conversación, conexión y datos |
| `buses/modem/aparato` | junta las funciones de un mismo módem |
| `buses/modem/ordenes` | las órdenes del usuario (`ayuda` las enumera) |
| `buses/modem/clientes` | atiende a los programas |
| `buses/modem/guardado`, `recuerdo` | lo que se recuerda entre arranques |
| `buses/modem/reinicio` | el `_RST` del ACPI de un módem PCIe |

- Un solo servicio: la familia va en `buses`, sin un proceso más.
- Los datos entran a la red como una interfaz que ofrece otro servicio, con anillos en
  memoria compartida.
- Órdenes: estado, PIN y PUK, radio, operadores, señal, bandas, APN, conectar y
  desconectar, itinerancia, datos usados, SMS, eSIM (listar, activar, desactivar, borrar,
  apodo, EID, descargar), FCC, despertar y reiniciar.
- APN, preferencias y, si el usuario lo manda, el PIN de cada SIM se guardan entre
  arranques como las redes de Wi-Fi, cifrados en `/sistema/modem`. El PIN no se le enseña
  a ningún programa.
- La llave está junto a lo cifrado, así que el cifrado protege poco: lo que guarda son los
  permisos (directorio 0700 y archivos 0600 del dueño de la máquina). Comprobado leyendo:
  la cuenta de una persona (número 1000 en adelante) no los puede leer. Sí los leen el
  super sudo, los servicios del sistema con todos los permisos, la sesión de emergencia sin
  `usuarios` y quien lea el disco desde fuera del sistema.
- Lo que cuenta el gestor (puertos descartados, reintentos) lo guarda la familia y lo enseña al
  describirse; la consola solo lleva lo que falla ([E-432](../errores/E-432.md)).
- Un rechazo AT escrito de otra forma (`+CME Error:`) se reconoce igual, y se espera su `OK`.
- Se maneja desde la orden `modem`, la ventana de datos móviles, el indicador de la barra
  y las claves `modem.*` de la configuración.
- Cambiar el PIN de la SIM (PUK, cambiarlo, exigirlo u olvidarlo) y la eSIM (instalar,
  activar, desactivar, borrar, apodar) piden el super sudo de la sesión
  ([E-420](../errores/E-420.md); 2026-12-27, escrito, sin compilar ni probar): la conexión de
  `sesion::MODEM` es limitada y la entera, `sesion::MODEM_ENTERO`, se quita cuando el super
  sudo se baja (`cambia_pin_o_esim` dice qué órdenes son). Ingresar el PIN para usar la SIM,
  recordarlo, y leer el EID, los perfiles y los avisos no lo piden.
- Un programa solo llega a la eUICC (la aplicación ISD-R) y solo con las órdenes de ES10:
  no puede hablar con el resto de la SIM.
- El desbloqueo FCC se elige por el fabricante y producto del módem y, donde el
  procedimiento lo pide, por el dato del fabricante del equipo en el SMBIOS.

El disco de lo recordado lo toca el hilo `modem-disco` (2026-12-28, escrito, sin compilar
ni probar; [E-430](../errores/E-430.md)): `archivos` puede estar esperando datos de un
módem. Las órdenes y los programas esperan a que llegue lo leído, sin detener a los
módems; lo que mandan a guardar se contesta cuando está en el disco, con el fallo si no se
pudo escribir, y antes de dormir se espera 1 s a lo pendiente.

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
- Que no se ha probado con un módem.
- La ventana de datos móviles no pide el super sudo: con PUK contesta que hay que hacerlo
  desde el intérprete.
- eSIM: solo por código de activación (sin búsqueda en el servidor de descubrimiento ni
  servidor por defecto de la eUICC); las raíces de la GSMA no vienen con el sistema y se
  dan con `--raices`; los avisos de activar, desactivar y borrar quedan en la eUICC sin
  mandarse.
- XMMRPC: el APN sin usuario ni clave, solo dirección IPv4 (de IPv6, el DNS) y la
  desconexión se pide por AT (`+CGATT=0`).
- QMI con tramas 802.3: la dirección de destino va a todos hasta aprender la del módem.
- PPP solo se usa donde no hay camino de datos propio.
- Contadores de datos cuando el módem solo habla AT.

## Pruebas
No tiene.
