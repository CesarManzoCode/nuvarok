---
id: respaldo
tipo: declaracion
capa: pieza
codigo: usuario/respaldo
depende_de: [comun, biblioteca, cripto, disco, usb, memoria, llamadas]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-045]
errores: [E-150, E-288]
zonas_protegidas:
  - ruta: usuario/respaldo/src/servicio.rs#Servicio::atender_almacen
    huella: ""
    motivo: "Cada pedido de guardar o cargar tiene que completarse, y la página de cada resultado va en el búfer en la posición del resultado; un desajuste entrega a un proceso la memoria de otra ranura."
  - ruta: usuario/respaldo/src/aparato.rs#Volumen
    huella: ""
    motivo: "Reparte las páginas del aparato, cifra y comprueba: un error pisa lo guardado, escribe fuera del rango o entrega datos malos."
  - ruta: usuario/respaldo/src/reserva.rs#Reserva
    huella: ""
    motivo: "Compacta moviendo objetos; si una mudanza no se anota en su ranura, esa página vuelve con los bytes de otra."
---

# respaldo

## Qué hace y qué promete
Servicio de modo usuario con la política de la memoria de respaldo e intercambio. El núcleo saca las páginas anónimas frías y las pide de vuelta al tocarlas (declaración [memoria](memoria.md)); este servicio decide dónde se guardan y cuándo. Mientras el usuario no decida otra cosa se comporta como un Linux normal, y toda la política se puede cambiar. El protocolo y el `Cliente` están en `src/lib.rs`. La investigación que lo alimenta es I-040.

**Mensaje inicial:** el canal «respaldo», el recurso `RespaldoMemoria` («respaldo»), y opcionalmente `Mediciones` («mediciones») y `Energia` («energia»). Sin mediciones hay que dar en bytes el límite de la memoria comprimida y no hay política de memoria crítica.

**Almacenes.** Cada uno es un respaldo del núcleo con su prioridad.
- *Memoria comprimida:* una página de un solo valor ocupa su valor; las demás se comprimen (LZ propio) en tramos de 64 KiB por clases de 64 bytes, que se compactan y se devuelven al núcleo. Límite: 200 milésimas de la memoria total, o el que se pida. Ofrece tres ranuras por cada página del límite.
- *Aparato:* un disco, una partición o un rango del servicio `disco`, un rango de una USB, o un aparato hecho de memoria del servicio (para pruebas). La página 0 es una cabecera (firma `NUVRESP1`, versión, tamaño, identificador). `PREPARAR` se niega si reconoce un sistema de archivos, una tabla de particiones u otro volumen, salvo con `FORZAR`. Las páginas van cifradas con AES-XTS (caja `cripto`) con una clave aleatoria de cada arranque y el número de escritura como ajuste; su suma queda en memoria. Lo que se guarda junto se escribe junto.
- Una parte de cada aparato (500 milésimas) se reserva para lo que descarga la memoria comprimida: lo más antiguo cuando pasa del 90 % de su límite (hasta el 80 %), por edad si se configura, y directamente lo que no comprime.

Lo que un almacén rechaza el núcleo lo ofrece al de menor prioridad; tras 64 rechazos seguidos deja descansar a ese respaldo.

**Lo que promete.** Una página que no vuelve como se guardó no se entrega: se completa con error y se registra con el almacén, la ranura y las sumas. Un guardado que no se puede hacer se completa con error y la página sigue en memoria. `QUITAR` contesta cuando todo volvió; quitar un aparato trae antes a memoria lo que la comprimida tenía en él, aunque pase de su límite, y dice las páginas perdidas.

**Política.** La del núcleo (empezar 60 y parar 90 milésimas libres, preferencia 60, 32 en vuelo, 7 páginas vecinas); límites por grupo (al pasarlos se expulsa lo que sobra); exclusiones; expulsión pedida de un proceso, de un grupo o de todos. Memoria crítica (menos de 20 milésimas libres o recuperables): avisa a los suscritos y, si sigue tras la gracia, termina al que más ocupa de los procesos y grupos declarados con `VIGILAR`, nunca uno excluido, y registra todos los candidatos con su tamaño.

**Quién no sale.** El núcleo excluye al que atiende un respaldo o un paginador, y la memoria que ellos crean.

**Camino al disco.** El núcleo excluye solo al que atiende el respaldo. `usb` (o su `anfitrion`), `disco` y `administrador` los excluye quien lanza el servicio (`Cliente::excluir`), antes de agregar un almacén en un aparato.

**Energía.** Antes de suspender vacía los aparatos; al reanudar comprueba sus cabeceras y avisa si alguna falta. La imagen de hibernación trae la memoria del servicio, con la clave y las sumas.

**Límites.** Un solo hilo: un aparato lento retrasa a los demás almacenes. Solo se puede terminar a quien se declaró, porque el núcleo no deja enumerar procesos. La memoria comprimida no va cifrada. La suma por página no es un código de autenticación.

Los avisos a un suscriptor lento se guardan en su buzón y salen cuando hay lugar. ([E-288](../errores/E-288.md); 2026-12-23, escrito, sin probar en la máquina real).

## Se toca libremente
Los valores por omisión de la política que no fijen un comportamiento, los textos del registro, el formato interno de la memoria comprimida y del compresor (nada de eso sobrevive al arranque).

## No tocar sin revisar
- `Servicio::atender_almacen`: el orden de resultados y páginas.
- `Volumen`: reparto, cifrado y comprobación; la cabecera es formato en disco.
- `Reserva`: las mudanzas de la compactación.

## Dónde tener más cuidado
- Ninguna espera del servicio puede depender de un proceso cuyas páginas puedan estar guardadas: todo el camino al aparato va excluido.
- El hilo que toma y completa pedidos nunca fija, mapea, lee ni escribe memoria de otro (si la página está guardada se esperaría a sí mismo): no recibe memorias de sus clientes, y al disco y a la USB manda sus propios búferes en mensajes (`Cliente::leer` y `escribir`, `BloquesUsb`), nunca `leer_memoria` ni `escribir_memoria`.
- El servicio [disco](disco.md) fija la memoria de quien le pide `LEER_MEMORIA` o `ESCRIBIR_MEMORIA` en hilos aparte: si está guardada en ese mismo disco, sigue atendiendo al respaldo mientras la trae ([E-150](../errores/E-150.md)).
- Los búferes de los pedidos se reservan al arrancar; no agregar reservas grandes en el camino de guardar.
- El núcleo avisa solo al pasar de no tener pedidos a tenerlos: hay que tomar hasta que dé cero.

## Pruebas
Sección «memoria de respaldo e intercambio» de `inicio`: lanza el servicio y excluye el camino al disco; política por omisión, rechazo de una inválida y energía; lanza un testigo (el mismo `respaldo.elf` con un canal «testigo»: `inicio` atiende un paginador y por eso su memoria nunca sale) y expulsa su memoria de contenido conocido (un valor, texto, ruido) con la memoria comprimida y con un aparato en memoria, comprueba que baja lo residente y que todo vuelve igual; quitar un almacén con páginas fuera; una página dañada a propósito llega como error; memoria crítica con un hijo excluido y otro no; en la zona `Uso::Respaldo` de la USB, negativa a pisar un volumen, ida y vuelta solo USB sin texto en claro en el aparato, y descarga de la comprimida a la USB y regreso. Al final no queda ningún almacén ni el servicio.
