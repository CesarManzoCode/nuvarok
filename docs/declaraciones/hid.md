---
id: hid
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/hid
depende_de: [biblioteca, controlador]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# hid

Biblioteca de los módulos HID de la familia `entrada`
([entrada](entrada.md)). Investigación:
[I-082](../investigacion/externa/I-082.md).

## Qué hace y qué promete
- `luces`: el color por HID++ 2.0 (0x8070, 0x8071) y por el informe de 90 bytes de Razer, para el
  módulo que ya tiene la interfaz. `Transporte::interfaz` y las zonas de color de `Protocolo`.
- `i2c`: el transporte de HID por I²C, que usan el módulo de entrada y los sensores.
- `descriptor.rs`: el descriptor de informes entero (HID 1.11, caps. 5 y 6), con
  topes de campos, colecciones, pila y usos. `informe.rs`: leer y armar campos.
- `interprete.rs`: cada colección de aplicación que se entiende es un aparato
  (teclado, ratón, consumidor y sistema, panel de precisión, pantalla táctil,
  lápiz, tableta, mando, volante, palanca, batería); las de fabricante se dejan.
  Suelta lo pulsado y los contactos si el aparato calla.
- `controlador_hid.rs`: `ControladorHid` sobre un `Transporte`. Pone el panel en
  modo de precisión (3) o la pantalla en multicontacto (2), pide el número de
  contactos y el certificado, enciende superficie y botones, la rueda fina y las
  luces.
- `fuerza.rs`: efectos PID 1.0 (constante, rampa, periódicos, condiciones,
  envolvente, ganancia) y vibración con ellos.
- `usb.rs`: transporte USB (descriptor por control, informes por interrupción,
  `SET_IDLE`, `SET_PROTOCOL` en los de arranque, suspensión del puerto, retiro).
- `dispositivo.rs`: `Dispositivo` corre un `Protocolo` (formato propio de un aparato) sobre un
  `Transporte` y lo presenta como controlador: para solo la vibración al vencer (5 s si no se dice,
  30 como mucho), repone luces y vuelve a preparar tras reanudar.
- `bluetooth.rs`: transporte sobre el canal de un aparato de Bluetooth y el protocolo de sus
  mensajes, que el perfil HID de Bluetooth tiene que hablar. `abrir` elige USB o Bluetooth.
- `rarezas.rs`: pantallas que marcan el contacto con otro bit, y las Wacom, que
  describen en páginas propias (0xFF0D, 0xFF00): se traducen a las normales y se
  les pide su modo de datos.
- `mapacalor/`: paneles que no calculan nada (IPTS y THC). `ControladorHid` los
  reconoce por su descriptor; de los mapas salen los dedos (`contactos`) y de las
  fichas o la señal de las antenas, el lápiz (`dft`). Coordenadas de 9600 por
  7200.
- El lápiz que da acimut y altitud sale con inclinación (el cero del acimut se
  toma en el eje Y; la especificación no lo dice). Las teclas de una tableta
  salen como botones.

Lo que llega del aparato es dato sin confianza: largos y posiciones se
comprueban.

## Se toca libremente
Los usos entendidos y las tablas de rarezas, cotejando la fuente.

## No tocar sin revisar
El orden de arranque de `ControladorHid`: descriptor, modos por informes de
característica y solo entonces escuchar.

## Dónde tener más cuidado
El análisis del descriptor: un descriptor mal armado no puede causar pánico.

## Lo que falta
- En los mapas de calor no hay calibrado por aparato ni rechazo de palma fino.
- Nada publica todavía aparatos de Bluetooth con el protocolo de `bluetooth.rs`.
- Correcciones del descriptor para aparatos que lo declaran mal (solo están las
  de `rarezas`).
- Los extras de fabricante de digitalizadores (háptica, gestos en el aparato,
  escalas propias) no se manejan; no hay autocentrado de volantes.

## Pruebas
Sin pruebas automáticas.
