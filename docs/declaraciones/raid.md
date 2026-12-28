---
id: raid
tipo: declaracion
capa: pieza
codigo: usuario/raid
depende_de: [comun, biblioteca]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-045]
errores: []
zonas_protegidas:
  - ruta: usuario/raid/src/conjunto.rs#preparar
    huella: ""
    motivo: "Antes de cambiar un miembro tienen que estar en el medio los bits de intención y la marca de «con escrituras». Sin eso, un corte deja copias o paridad distintas sin que nada lo diga."
  - ruta: usuario/raid/src/conjunto.rs#guardar
    huella: ""
    motivo: "Orden de cada anotación: vaciar los datos, mapa de bits (con la cuenta de eventos nueva), superbloque, vaciar. Un superbloque que llega antes que los datos da por sincronizado o reconstruido lo que no lo está."
  - ruta: usuario/raid/src/conjunto.rs#fallar
    huella: ""
    motivo: "Decide qué miembro sale. Nunca saca la última copia de algo, y quien sale queda anotado en los demás antes de dar la escritura por buena."
  - ruta: usuario/raid/src/conjunto.rs#asentar
    huella: ""
    motivo: "Único sitio que quita bits de intención. No los quita si falta un miembro ni los de tramos sin sincronizar."
  - ruta: usuario/raid/src/armado.rs#armar
    huella: ""
    motivo: "Decide qué miembros valen (cuenta de eventos y tabla de papeles) y cuándo no se arma. Aflojar una regla deja entrar datos viejos o rearma basura con la paridad."
  - ruta: usuario/raid/src/geometria.rs#Geometria
    huella: ""
    motivo: "Dice dónde está cada sector en el disco. Cambiarlo desordena los conjuntos ya escritos y deja de coincidir con mdadm."
---

# raid

Junta varios aparatos de bloques en uno, con redundancia o sin ella. Es una
biblioteca que corre dentro de quien la usa (el servicio [capas](capas.md)). El
formato en disco es el superbloque md de versión 1, el de mdadm; lo aprendido
de él está en [I-042](../investigacion/externa/I-042.md). El código es propio
([D-011](../decisiones/D-011.md)).

## Qué hace y qué promete

**Niveles**: lineal, 0 (con miembros de distinto tamaño), 1, 10 (copias
cercanas, lejanas y desplazadas), 4, 5 y 6 (disposiciones izquierda y derecha,
simétrica y asimétrica), de uno a 1920 miembros, con repuestos. Superbloque
1.0, 1.1 y 1.2.

**Interfaz**:
- `reconocer(ap)` → `InfoMiembro` o nada.
- `crear(miembros, repuestos, &Opciones)` y `armar(miembros, &OpcionesArmar)` →
  `Conjunto`, que es un `AparatoBloques`. `Conjunto<D>` admite aparatos
  prestados; `Conjunto` a secas es el de aparatos propios.
- `estado`, `marcar_fallido(i)`, `quitar(i)`, `agregar`, `avanzar(max_bloques)`,
  `comprobar(reparar)`, `crecer(nuevos)`, `detener`, `tomar_avisos`,
  `ultimo_error`. El índice `i` es el orden en que se dieron los aparatos.

- `firmware`: los volúmenes que hizo el firmware de la máquina, en Intel RST
  (IMSM), DDF de SNIA y Promise (el de los chips AMD y ATI anteriores a
  RAIDXpert2), según [I-129](../investigacion/externa/I-129.md). `reconocer(ap)`
  → `Formato`; `claves(ap)` → con qué se juntan los discos de un grupo;
  `Grupo::abrir` → el contenedor, con sus volúmenes y repuestos, y `Grupo::armar` → un
  `Conjunto` por volumen. IMSM reconoce cada disco por su número de serie, que da quien
  llama. Los volúmenes de un mismo grupo comparten el contenedor: un disco que uno da por
  fallido no sale si otro lo necesita (2026-12-27, escrito, sin compilar ni probar).

**Promesas**:
- Un volumen del firmware con RAID 1, 5 o 10 se escribe: se anota en sus metadatos que
  está en uso, los discos que fallan y por dónde va la reconstrucción. Las regiones con
  escrituras a medias se anotan en un mapa propio, que solo vale si es de la misma
  generación que los metadatos; si el firmware u otro sistema los tocó, se sincroniza todo.
- Un disco de reemplazo entra al grupo con `agregar_disco`; el que falta se rehace solo, de
  uno en uno y sin otra sincronización pendiente. No se usan los discos que el firmware dio
  por fallidos o atrasados. Abrir un grupo no escribe nada.
- Un miembro que falla una escritura sale del conjunto y queda anotado en los
  demás antes de que la escritura se dé por buena. El que tiene la última copia
  de algo no sale: el error va a quien pidió la operación.
- Una lectura que falla se saca de las demás copias o de la paridad y se
  reescribe; si la reescritura falla, ese miembro sale.
- No usa un miembro atrasado (cuenta de eventos) ni uno que los demás dieron
  por fallido. Se arma sin un miembro solo con `degradado`; un RAID4, 5 o 6 con
  escrituras a medias y sin un miembro de datos, solo con `forzar_sucio`.
- Mapa de bits interno de intención de escritura (encendido por defecto en los
  niveles con redundancia): tras un corte se sincroniza solo lo marcado.
- `avanzar` hace un trabajo por vez: sincronizar, reconstruir (el repuesto
  entra solo) y comprobar o reparar. El punto queda en el disco cada 16 MiB, al
  terminar y al detener, y se reanuda al volver a armar. `terminado` dice que
  no queda trabajo.
- Si al reconstruir no hay de dónde sacar un tramo, el miembro nuevo lo anota
  como sector malo: leerlo da error, no datos inventados.
- `crecer`: espejos nuevos en RAID1, miembros al final en lineal, y el espacio
  que hayan ganado los miembros en RAID1, 4, 5, 6 y 10 (no en 10 lejano).
- Los errores dicen miembro, sector y causa. En `AparatoBloques` salen como
  `Aparato(codigo)`, con la clase (1 miembro, 2 datos perdidos, 3 superbloque,
  4 otro) en los bits 56 a 63, el miembro en 40 a 55 y el sector en 0 a 39; el
  texto completo lo da `ultimo_error`.

**No admite** (error con su causa): remodelar (cambiar franja, nivel o cantidad
de lugares con paridad o RAID10), conjuntos con diario, PPL, mapa en grupo o
remodelación a medias, RAID10 con copias cercanas y lejanas a la vez, y las
disposiciones de paridad que no son las cuatro de arriba. No arma superbloques
0.90.

**Costos y límites**:
- RAID4, 5 y 6 no juntan escrituras ni guardan franjas en memoria: una
  escritura menor que una fila lee la fila para rehacer la paridad.
- El punto de una comprobación a medias va en el relleno de la cabecera del
  mapa de bits (md no lo guarda); sin mapa, se pierde al detener.
- Que mdadm arme un conjunto hecho aquí, y al revés, sale del formato
  documentado; no se ha comprobado con mdadm.

## Lo que falta

- Del firmware, solo se leen: RAID 5 de IMSM con el diario en otro disco, y DDF con lista
  de sectores malos. Promise va sin registro de regiones: tras un corte se sincroniza entero.
- IMSM: mientras se rehace un disco, la pantalla del firmware mostraría 0 % (no se le anota
  el avance), y un disco sin número de serie no puede entrar al grupo. El diario PPL que
  hubiera dejado otro sistema se invalida la primera vez que se escribe, no se repite.
- Promise: el bit que marca la reconstrucción se tomó solo de FreeBSD.
- RAIDXpert2 (AMD Ryzen): no hay descripción pública de su formato; sus discos no
  se reconocen.
- De IMSM: volúmenes a medio cambiar de forma, con caché en NVM, partidos entre
  controladoras o RAID 1E. De DDF: discos de 4 KiB por bloque, RAID 6, 1E de copia
  corrida, RAID 50 y demás anidados que no sean espejos en franja. Todo eso da
  `NoSoportado`, salvo los discos DDF de 4 KiB, que no se reconocen.
- Los formatos de otros fabricantes de RAID por software (Silicon Image, JMicron,
  VIA, NVIDIA): no se reconocen.

## Se toca libremente

- Los tamaños elegidos al crear (tramo del mapa, alineación de los datos) y
  cada cuánto se guarda el punto.
- El texto de avisos y errores.

## No tocar sin revisar

- `conjunto.rs#preparar`, `#guardar` y `#asentar`: el orden en que las cosas
  llegan al medio.
- `conjunto.rs#fallar`: quién sale y quién no puede salir.
- `armado.rs#armar`: qué miembros valen y cuándo se rechaza.
- `geometria.rs`: el lugar de cada sector.

## Dónde tener más cuidado

- Mientras falta un miembro no se quitan bits del mapa: mdadm puede volver a
  sumarlo poniendo al día solo lo marcado.
- Con la sincronización pendiente la paridad no vale: ahí no se usa para
  rearmar un dato ilegible.
- En md, el orden de las franjas en Q empieza en la que sigue a Q; en las
  disposiciones asimétricas no es el orden lógico.
- Un `Conjunto` que se suelta sin `detener` queda como tras un corte: marcado
  con escrituras, y se sincroniza al volver a armarlo.

## Pruebas

`firmware` no tiene ninguna: no se ha compilado ni probado con un disco. Lo demás,
en [inicio](inicio.md) (`pruebas/raid.rs`), con discos en memoria que fallan a
pedido y con partes de la zona `Uso::Raid` de la USB:
- cada nivel y disposición (y los tres superbloques) escribe, relee, comprueba
  la paridad o las copias, se detiene y se arma en otro orden;
- cada nivel con redundancia sigue sin los miembros que tolera, no deja sacar
  uno de más y no se arma incompleto sin permiso;
- reconstrucción en el repuesto, interrumpida y reanudada;
- miembro atrasado, quitado y vuelto a agregar;
- lectura mala corregida; escritura mala que saca al miembro;
- corte de luz a media escritura: rechazo sucio y degradado, sincronización
  solo de lo marcado, nada fuera de lo escrito cambia;
- comprobación interrumpida, reanudada y reparación;
- crecer con un espejo, con un miembro de lineal y con miembros mayores;
- en la USB, RAID1 y RAID5: crear, escribir, detener, armar y leer sin un
  miembro.
