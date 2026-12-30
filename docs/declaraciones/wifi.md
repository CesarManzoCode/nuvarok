---
id: wifi
tipo: declaracion
capa: pieza
codigo: usuario/wifi, usuario/controlador/src/familias/wifi.rs
depende_de: [comun, biblioteca, administrador, archivos-cliente, controlador, cripto, entorno, paquetes, red, wifi-80211, wifi-seguridad]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-041, D-061]
errores: [E-314, E-415, E-421, E-430, E-439]
zonas_protegidas:
  - ruta: usuario/wifi/src/conexion.rs
    huella: ""
    motivo: "Qué punto se acepta, con qué seguridad y en qué momento pasan los datos. Aflojar una comprobación deja entrar a una red falsa o manda en claro lo que debía ir cifrado."
  - ruta: usuario/wifi/src/llavero.rs
    huella: ""
    motivo: "Qué se cifra, quién lo cifra y qué se descarta. Un número de paquete repetido con la misma clave rompe CCMP y GCMP."
  - ruta: usuario/wifi/src/guardadas.rs
    huella: ""
    motivo: "Guarda las contraseñas de las redes. Cambiar el formato sin leer el anterior las pierde."
  - ruta: usuario/wifi/src/propio.rs
    huella: ""
    motivo: "No emite en un canal con radares sin haberlo oído, y lo deja si aparece uno: es obligación legal en cada país."
---

# wifi

Servicio (`wifi.elf`) que maneja las tarjetas Wi-Fi ([D-041](../decisiones/D-041.md)).
Fuentes en [I-071](../investigacion/externa/I-071.md) (802.11) e
[I-072](../investigacion/externa/I-072.md) (seguridad); lo de compartir la conexión en
[I-119](../investigacion/externa/I-119.md). Escrito el 2026-12-26; **sin
compilar ni probar en la máquina real**. Módulos:
[ctl-wifi-broadcom-fmac](ctl-wifi-broadcom-fmac.md),
[ctl-wifi-broadcom-smac](ctl-wifi-broadcom-smac.md) y
[ctl-wifi-marvell](ctl-wifi-marvell.md).

## Qué hace y qué promete

### Partes
| Parte | Qué es |
|---|---|
| `familias/wifi.rs` | Familia `wifi`: el trait `ControladorWifi` de los módulos. |
| [wifi-80211](wifi-80211.md) | Tramas, canales, regiones, agregación, tasas, punto de acceso. Sin hardware. |
| [wifi-seguridad](wifi-seguridad.md) | WPA, WPA2, WPA3, OWE, 802.1X, FT y cifrado por software. Sin hardware. |
| `wifi/src/servicio.rs` | Tarjetas (`controlador::gestor`), clientes, interfaces en [red](red.md) y energía. Un solo hilo. |
| `radio`, `buscar`, `conexion`, `estancia`, `propio`, `datos`, `llavero`, `vista` | Una tarjeta. |
| `guardadas` | Las redes guardadas y sus ajustes. |
| `del_equipo` | Las variables UEFI, el nombre del equipo (SMBIOS) y el aparato de ACPI de las tarjetas cuyo módulo los pide (`pci-con-firmware`), y el nombre del equipo a las SDIO que lo piden (`sdio-con-equipo`); los demás módulos no los reciben. Llegan al lanzar el servicio o, si la tarjeta se conecta en marcha, se le piden entonces a [sistema](sistema.md) por el canal de `LECTOR_DEL_EQUIPO`: el servicio nunca tiene el recurso, y las variables solo se leen con una tarjeta Intel. La lectura y el formato son la pieza `controlador::del_equipo`, la misma del [sonido](sonido.md). |
| `direccion` | Lo de cada red que se le pone a la interfaz en `red`. |
| `mando` | Cómo se le dicen las cosas a una persona (consola, ventana e indicador). |
| `protocolo` y `cliente` | Lo que usan los demás programas. |

### Promesas
- Corre aunque no haya tarjeta, administrador, catálogo ni `red`: lo que no puede lo dice.
- Cada tarjeta es una interfaz ofrecida a `red`; DHCP y rutas son de `red`. El punto
  propio es otra interfaz, y al ofrecerla pide a `red` que la comparta (`COMPARTIR`).
- Cada red guardada puede llevar dirección fija, DNS propios y la marca de datos medidos
  (`AjustesRed`): se le ponen a la interfaz mientras se está en ella y se quitan al salir.
  Medida significa métrica 1000: cualquier otra conexión le gana.
- Conectada 20 s sin dirección, el estado dice que la red no tiene DHCP.
- Con una red guardada automática se conecta sola, y vuelve a intentarlo si se cae.
  `DESCONECTAR` la detiene hasta que se pida o se reinicie.
- Se muda a otro punto de la misma red si el actual se oye a menos de -70 dBm y el otro
  gana por 8 dB, no más de una vez cada 30 s.
- El fallo de una conexión queda completo en `Estado::fallo` y en la red guardada.
- En una red de empresa sin raíces ni huella no se conecta: dice la huella que mostró el
  servidor para que la persona decida.
- Al dormir el equipo suelta la conexión. Con `despertar` en 1 (de fábrica, 0) la conserva
  en las tarjetas que saben, y un paquete mágico lo despierta. Se pone con `wifi despertar si`,
  en «Energía» de la ventana o con `wifi.despertar`; [red](red.md) no tiene una opción igual.
- Las contraseñas no salen: `guardadas()` no las devuelve.
- Las redes se guardan en `/sistema/wifi`: `redes`, cifrado con ChaCha20-Poly1305, y su
  clave aparte en `llave`, que solo lee el dueño. Sin almacén, quedan en memoria.

### Cómo se arranca
`inicio` le da los canales `wifi` (su primer cliente), `administrador`, `catalogo` y `red`.
Corre dentro del [anfitrion](anfitrion.md) si la tarjeta comparte grupo de aislamiento con
otro manejador. [sistema](sistema.md) recibe una conexión (`recibe::WIFI`) y le da el
almacén cuando el disco está montado.
El disco lo toca el hilo `wifi-disco`, no el del servicio (2026-12-28, escrito, sin compilar
ni probar; [E-430](../errores/E-430.md)): una carpeta de red puede llegar por esta tarjeta.
Lo leído se aplica al llegar, sobre lo cambiado mientras tanto, que vale más; lo que un
programa manda a guardar se contesta cuando está en el disco, con el fallo si no se pudo
escribir, y antes de dormir se espera 1 s a lo pendiente.

### Cómo se usa desde el escritorio, la consola o la configuración
- **Consola**: orden `wifi` ([interprete](interprete.md)).
- **Escritorio**: ventana «Wi-Fi» ([aplicaciones](aplicaciones.md)) e indicador en la barra
  ([escritorio](escritorio.md)).
- **Configuración**: `wifi.encendido`, `wifi.pais`, `wifi.ahorro`, `wifi.despertar` y
  `wifi.mac_aleatoria`
  ([configuracion](configuracion.md)). Las redes y sus contraseñas no van en los archivos de
  configuración, que lo puede leer cualquiera.

Los programas piden la conexión a `sistema` (`CANAL` con `sesion::WIFI`) y usan
`wifi::Cliente`: `tarjetas`, `buscar`, `redes`, `conectar`, `conectar_guardada`,
`desconectar`, `guardadas`, `guardar` (el secreto vacío conserva el que había), `olvidar`,
`prioridad`, `ajustes`, `fijar_ajustes`, `estado` (con dirección, puerta y DNS), `encender`,
`punto`, `quitar_punto`, `estaciones`, `expulsar`, `monitor`, `pais`, `ahorro`, `despertar`, `preferencias` (lo
puesto con esos dos), `detalle`,
`suscribir` y, sin esperar, `pedir_panel` y `mirar_panel`.

Toda conexión puede todo, salvo dar el almacén, que es solo de la de arranque y de las
abiertas desde ella.

### Cómo se escribe un módulo
Familia `wifi`, `Box<dyn ControladorWifi>`, por PCIe, USB o SDIO. La cabecera de
`familias/wifi.rs` dice lo mínimo de cada reparto y el orden de las llamadas.
- **`Reparto::Equipo`**: el servicio arma las tramas 802.11. Lo que el firmware haga por su
  cuenta se anuncia en `descarga` y el servicio deja de hacerlo; lo que el chip sabe, en
  `Capacidades::sabe`. Anunciar algo que no hace deja la conexión muda.
- **`Reparto::Firmware`**: el servicio dice a qué red conectarse y las tramas cruzan como
  Ethernet.
- **802.11r con firmware**: el servicio hace el cambio rápido si el módulo anuncia
  `sabe::AUTENTICA_FT` (el firmware deja mandarle la autenticación).
- **Punto de acceso con firmware**: al entrar una estación el servicio llama a
  `estacion`, para el módulo que necesita saberlo antes de sus claves.
- Lo no implementado conserva la respuesta del trait (`NoSoportado`) y el servicio usa su
  otro camino: busca cambiando de canal, cifra él, no agrega.
- Ninguna función espera al aire: lo que tarda contesta con un `Evento` desde `atender`.
- Los contextos de canal los numera el servicio. El 15 es el del punto propio y puede
  llevar el mismo canal que otro: un chip de un solo canal lo acepta si coinciden.
- `Evento::JuntaHasta` dice hasta cuánto juntar en un A-MSDU; el chip que nunca lo manda
  junta en los `BlockAck` que lo acordaron. `Evento::Durmio`, una vez mandado, reemplaza a
  los bits de ahorro de las tramas.
- Si el firmware se cae, el módulo lo rearranca y avisa `Evento::Rearrancado`; el servicio
  vuelve a poner todo.
- `poner_clave` contesta `UsoClave`: quién pone la cabecera, el MIC y la gestión.

## Se toca libremente
Textos, plazos de búsqueda y los umbrales de mudanza.

## No tocar sin revisar
Las zonas protegidas de arriba, por su motivo. El trait entra en la huella de los módulos:
cambiarlo los reconstruye todos.

## Dónde tener más cuidado
- Lo que sigue a la respuesta de asociación (OWE, cambio rápido) lo comparten los
  dos repartos: no se escribe dentro de uno ([E-415](../errores/E-415.md)).
- Lo que se acuerda al asociarse (como el preámbulo corto) no se le da al chip antes ([E-439](../errores/E-439.md)).
- Un solo hilo atiende todas las tarjetas: nada puede bloquearlo. El túnel TLS de 802.1X
  corre en un hilo aparte.
- Todo lo que llega del aire es ajeno: se lee con largos comprobados.
- `BASE_APARTE` (`entorno::servidor`) separa las claves del gestor de las del servidor.
- Al volver a dar el almacén se renumeran las redes guardadas en uso.

## Lo que falta
- **Módulos**: una tarjeta sin módulo que la maneje no aparece en `tarjetas()` o aparece
  con su `fallo`.
- **Interfaz de usuario**: no hay actualización por avisos en la ventana (pregunta cada
  segundo); la ventana lee certificados solo por ruta absoluta escrita; el ahorro actual no
  se puede consultar; el punto de acceso no se guarda para el siguiente arranque.
- **Red medida**: solo cambia qué conexión se prefiere; ningún programa deja de bajar cosas
  por ella.
- **WPS, Wi-Fi Direct (P2P) y Passpoint**: no hay operación para pedirlos.
- **FT**: solo por el aire, no a través del punto actual (sobre el DS).
- **Punto propio**: solo comparte IPv4; sin OWE (sin contraseña queda abierto), sin
  baliza protegida, sin TWT, sin 802.11k/v/r y con un solo enlace.
- **Canales**: 80+80 MHz, solo como estación y si el chip lo anuncia; el punto propio no lo
  ofrece y un chip que no lo tenga usa 80.
- **Agregación**: ventana de 1024 de 802.11be (queda en 512) y A-MSDU de más de 1500 bytes de datos.
- **Búsqueda por software**: usa la dirección de la tarjeta, no una al azar.
- **Medidas 802.11k**: solo la de balizas, con lo ya oído, y la del enlace; las demás se niegan.
- **Despertar al equipo por Wi-Fi**: solo con paquete mágico. Los demás motivos del trait
  nadie los pide.

## Pruebas
La sección `wifi` de [inicio](inicio.md): lanza el servicio, lista las tarjetas, guarda y
olvida una red, comprueba que se rechaza un perfil inválido y, si hay tarjeta, muestra las
redes a la vista. No se conecta a ninguna.
