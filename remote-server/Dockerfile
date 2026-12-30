# Build: Maven + JDK 21. Runtime: JRE enxuto, usuário não-root.
# A imagem é multi-arch (amd64/arm64): roda na VM ARM da Oracle.
FROM maven:3.9-eclipse-temurin-21 AS build
WORKDIR /build
COPY pom.xml .
RUN mvn -B -q dependency:go-offline
COPY src ./src
RUN mvn -B -q package -DskipTests

FROM eclipse-temurin:21-jre-alpine
RUN addgroup -S orbita && adduser -S orbita -G orbita
WORKDIR /app
COPY --from=build /build/target/*.jar app.jar
USER orbita
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=40s --retries=3 \
  CMD wget -q -O /dev/null http://127.0.0.1:8080/api/v1/health || exit 1
ENTRYPOINT ["java", "-XX:MaxRAMPercentage=75", "-jar", "app.jar"]
