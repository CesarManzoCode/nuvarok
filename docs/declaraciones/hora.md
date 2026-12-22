---
id: hora
tipo: declaracion
capa: pieza
codigo: usuario/hora/
depende_de: [comun, biblioteca, red, reloj]
decisiones: [D-011, D-017, D-029, D-031, D-035, D-045]
errores: [E-212]
zonas_protegidas:
  - ruta: usuario/hora/src/ntp.rs#validar
    huella: ""
    motivo: "Es lo que separa la respuesta de un servidor de la de cualquiera: el origen se compara antes de obedecer nada, ni siquiera un Kiss-o'-Death."
  - ruta: usuario/hora/src/disciplina.rs#corregir
    huella: ""
    motivo: "Decide cuándo el reloj salta: aflojarlo atrasa de golpe la hora a todos los programas."
---

# hora

Sincronización de la hora por red: un cliente NTPv4 (RFC 5905) de modo usuario.
Investigación: [I-045](../investigacion/externa/I-045.md). Sin NTS (RFC 8915)
ni autenticación por clave.

## Qué hace y qué promete

### Arranque
Programa `hora.elf`. Su mensaje inicial trae: el canal `hora` (su primer
cliente; al cerrarse, el servicio deja el reloj con solo la corrección de
deriva y termina), el canal `red` (sin él no consulta a nadie), el recurso de
reloj `reloj` (sin él mide y no corrige) y el de energía. Hoy solo lo lanza
`inicio`, en su prueba.

### Servidores
- Sin decisión del usuario: los que dé DHCP (opción 42, `SERVIDORES_NTP` de
  [red](red.md)) y hasta 4 direcciones de `pool.ntp.org`. Cada uno se apaga con
  la política.
- El usuario agrega por nombre o dirección, con su puerto y cuántas de sus
  direcciones usar (1 a 4), y quita. Tope: 16. No se guarda entre arranques.
- Los nombres se resuelven en un hilo aparte (`red::dns`, A y AAAA, ordenadas
  por RFC 6724); un nombre que falla se reintenta a los 64 s y cada vez el doble.

### Consultas
- Cada una por un socket nuevo en un puerto al azar (49152 a 65535), con solo
  la versión, el modo y una marca al azar de 64 bits en la transmisión: la hora
  propia no se envía.
- Se acepta solo lo que viene de la dirección y puerto consultados, en modo
  servidor, con la marca en el origen. Lo demás se cuenta y se sigue esperando
  (2 s).
- Estrato 0: `DENY` y `RSTR` descartan al servidor; `RATE` y los demás códigos
  duplican su intervalo y ese pasa a ser su mínimo. Sin sincronizar (LI 3 o
  estrato 16) o con distancia a la raíz de 1,5 s o más, no se usa.
- Ráfaga de 4 a 2 s al empezar, al reanudar y al aparecer red. Después, cada
  64 a 1024 s (configurable de 2⁴ a 2¹⁷): se alarga mientras el desfase quepa
  en el ruido y se acorta si no; lo que no contesta se consulta cada vez menos.

### Hora
- Filtro de 8 muestras por servidor (manda la de menor retardo), intersección
  que descarta a los que no tocan a la mayoría, agrupamiento y combinación por
  peso inverso a la distancia. Sin mayoría, el reloj no se toca. La primera
  corrección espera a que todos acaben su ráfaga (10 s como mucho).
- Las muestras se guardan contra el reloj monotónico, así que un salto o una
  corrección del reloj no las invalida.
- Primera corrección (arranque y reanudación): salta si pasa de 128 ms. Después
  no atrasa de golpe salvo más de 1000 s, y lo dice; adelanta de golpe solo si
  dos mediciones seguidas lo ven atrasado más de 128 ms. Lo demás se corrige
  cambiando la velocidad (hasta 500 ppm) y al absorberlo queda la deriva.
- Deriva: pendiente por mínimos cuadrados de las últimas 16 mediciones, con al
  menos 4 y 256 s entre la primera y la última.
- Segundo intercalar: lo que anuncie la mayoría se aplica al acabar el mes; se
  absorbe cambiando la velocidad (por omisión), se salta o se ignora.
- Reanudar de una suspensión: se tiran las muestras y se vuelve a empezar (el
  monotónico no cuenta lo dormido). Un aviso de `red` de interfaz, enlace o
  dirección vuelve a leer DHCP y a consultar a lo que no contestaba.

### Modo de observación
Mide y dice todo, sin tocar el reloj.

### RTC
Con `guardar_rtc` (encendida por omisión), disciplinando y sincronizado, guarda
la hora con `RelojParedGuardar` tras la primera medición, cada 11 minutos y al
terminar (ver [reloj](reloj.md)): en UTC, como el núcleo la lee. Nunca al
observar. `Estado::guarda_rtc` es verdadero solo si todo eso se cumple y el
último intento no falló.

### Protocolo
`CanalLlamar` con `orden` y `valor` (ver `protocolo.rs`): `ESTADO` (1),
`SERVIDORES` (2), `AGREGAR` (3), `QUITAR` (4), `SINCRONIZAR` (5), `POLITICA`
(6), `FIJAR_POLITICA` (7), `CONECTAR` (8). `hora::Cliente` los envuelve. Hasta
16 clientes.

## Se toca libremente
Los tiempos de ráfaga y espera, los topes, los textos y los cuerpos que cumplan
lo de arriba.

## No tocar sin revisar
- `ntp.rs#validar`: el origen se comprueba antes que el estrato; al revés,
  cualquiera puede callar a un servidor con un KoD falso.
- `disciplina.rs#corregir`: las condiciones del salto.

## Dónde tener más cuidado
- `servicio.rs` corre en un solo hilo: nada en él puede esperar más que una
  llamada corta a `red`; lo que tarda va a otro hilo.
- La configuración del arranque (predeterminados y DHCP) empieza a resolverse
  antes de que llegue el primer cliente: quien quiera observar fija la política
  enseguida, antes de los ~6 s que tarda la primera corrección.
- DHCPv6 (opción 56, RFC 5908) no se lee: en una red solo IPv6 quedan los
  predeterminados y los del usuario.

## Pruebas
Sección «sincronización de la hora por red» de `inicio`, con servidores
simulados sobre el bucle local: lanzamiento y política; selección de dos buenos
(+3 s) contra un mentiroso (+9 s), KoD `RATE` y `DENY`, sin sincronizar y marca
ajena, sin que el reloj se mueva; corrección gradual de 50 ms durante 2,5 s,
después deshecha; medición contra servidores públicos si hay salida (si no, no
soportado); que `RelojParedGuardar` sin el recurso se niega (el RTC no se
escribe: toda la sección corre con `guardar_rtc` apagado); y fin del servicio al
cerrar su canal. No prueban la escritura del RTC, el salto del
reloj, el segundo intercalar, la deriva ni la reanudación.

Fecha de esta declaración: 2026-12-21.
