---
id: ctl-wifi-intel
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/intel
depende_de: [controlador, biblioteca, intel-wifi, wifi]
decisiones: [D-011, D-017, D-029, D-035]
errores: [E-314, E-375]
zonas_protegidas: []
---

# ctl-wifi-intel

## Qué hace y qué promete
Los wifi Intel de la serie 7000 en adelante, en ranura o repartidos con el
chipset: 3160, 7260, 7265, 3165, 3168, 4165, 8260, 8265, 9260, 9560, AX200,
AX201, AX210, AX211, AX411, BE200, BE201, BE202 y BE211. Usa el firmware más
nuevo de `iwlwifi-*.ucode` que sepa manejar.

Busca (también en 6 GHz), conecta, pasa datos con agregación, cifra en el chip,
ahorra energía entre balizas, hace de punto de acceso junto a la conexión en el
mismo canal, y de monitor. En wifi 7 lleva una conexión de dos enlaces (EMLSR).
Sigue la región que fija el firmware (LAR). Si el firmware se cae, muestra lo que
dejó dicho, lo vuelve a cargar y avisa `Rearrancado` para que el servicio ponga
todo de nuevo; más de cuatro caídas en un minuto esperan 30 s. Con mucho calor se
apaga 5 s. Al suspender apaga el chip; al despertar carga el firmware otra vez.

De 22000 en adelante las tasas, los números de secuencia y la agregación los
lleva el firmware. En 7000 a 9000 los lleva el módulo (`viejo/`).

## Se toca libremente
Capacidades declaradas, plazos, textos, y los tiempos de búsqueda.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- La forma de cada orden depende de la versión que el firmware anuncia (`v`).
  Si anuncia la capacidad 110 sin decir la versión de una orden de enlace o de
  estación, es la 1.
- `enlaces.rs`: el orden es canal, MAC, enlace y estación; deshacer va al revés.
- `recepcion.rs`: los 9000 entregan al revés las direcciones de cada parte de un
  A-MSDU, y el relleno va detrás del IV solo si el chip descifró.
- `viejo/estaciones.rs`: si la secuencia salta con la cola vacía, la cola de
  agregación se configura otra vez.
- Un campo en cero no siempre quiere decir «nada»: véase E-375.

## Pruebas
Sin pruebas en hardware ni compilación.

## Lo que falta
- Límites de potencia de la plataforma (ACPI y UEFI: SAR, WRDS, EWRD, WGDS, PPAG,
  LARI, SGOM, TAS). El módulo no los recibe: quedan los que el firmware trae y los
  de la región, sin los del fabricante del equipo.
- Potencia de los puntos de 6 GHz (EIRP y PSD de la baliza): se manda «sin límite
  propio» y rige el del firmware.
- Quedarse en un canal ajeno, y reservar el canal si no es para conectarse:
  `proteger` contesta que no está soportado.
- 80+80 MHz, partir tramas y WEP por el chip: contesta que no está soportado; el
  WEP lo cifra el servicio. TKIP solo como estación, y en 7000 a 9000 también lo
  hace el servicio.
- Punto de acceso con gestión protegida de grupo (BIP) solo si el firmware lo
  dice; en 7000 a 9000 la cifra el servicio.
- Punto propio en 22000 en adelante: no avisa qué clientes duermen; el firmware
  guarda lo suyo. Las tramas nulas no se pueden enviar.
- A-MSDU al enviar, STBC en las tasas por software, MU-EDCA, TWT y el ahorro de
  antenas (SM PS).
- En 7000 a 9000, con calor solo se frena el envío.
- Radar: el chip no busca; los canales de radar son de solo escuchar.
- Despertar al equipo por la red (WoWLAN).
- Puntos de acceso de más de un enlace.
